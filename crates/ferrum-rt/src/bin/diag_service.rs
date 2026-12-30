// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

//! Standalone `#![no_std]` Userspace Diagnostic Service for Ferrum (`WP-11`).
//!
//! Runs at CPL=3, started automatically by the production `kernel-image` via the
//! existing static ELF64 loader and Limine module mechanism (`/boot/diag-service.elf`).
//! Communicates exclusively through the published `v1` syscall ABI and explicitly
//! provisioned Capabilities (`UserBootInfo`).

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
compile_error!("diag-service must be built for x86_64-unknown-none");

use core::panic::PanicInfo;

use ferrum_rt::diag_proto::{
    DIAG_OP_PING, DIAG_OP_PROBE_DENIED, DIAG_OP_SHUTDOWN, DIAG_OP_WRITE,
    DIAG_REQ_FLAG_USE_FORGED_CAP, DIAG_RESP_FLAG_EFFECT_COMMITTED, DIAG_RESP_FLAG_NONE,
    DIAG_STATUS_DENIED, DIAG_STATUS_MALFORMED, DIAG_STATUS_OK, DIAG_STATUS_OP_FAILED,
    decode_request, encode_response, is_supported_op,
};
use ferrum_rt::{
    ABI_VERSION_1, ERR_DOMAIN_MISMATCH, ERR_PERM_DENIED, ERR_WOULD_BLOCK, MAX_ABI_INLINE_PAYLOAD,
    UserAbiInfo, UserBootInfo, UserCompletionToken, UserIpcRecvRes, UserIpcSendReq,
    WAIT_COND_READABLE, sys_abi_info, sys_diag_write, sys_ipc_recv, sys_ipc_send, sys_ipc_wait,
    sys_proc_exit,
};

/// Hard bound on requests processed per service instance (no unbounded loops).
const MAX_SERVICE_REQUESTS: usize = 16;

/// Distinct exit code when a diagnostic side effect committed but response send failed.
const EXIT_RESP_SEND_AFTER_COMMIT: u64 = 31;
/// Distinct exit code when response send failed without a committed side effect.
const EXIT_RESP_SEND_FAILED: u64 = 32;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start(boot_info_ptr: *const UserBootInfo) -> ! {
    if boot_info_ptr.is_null() {
        sys_proc_exit(1);
    }
    // SAFETY: Kernel maps and populates `UserBootInfo` at `boot_info_ptr` before entering Ring 3.
    let boot = unsafe { &*boot_info_ptr };
    if boot.size != 64 || boot.version != ABI_VERSION_1 || boot.abi_version != ABI_VERSION_1 {
        sys_proc_exit(2);
    }

    // Verify Ring 3 execution (CPL == 3).
    let cs: u16;
    // SAFETY: Reading the CS segment selector is unprivileged and non-mutating.
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    if (cs & 3) != 3 {
        sys_proc_exit(3);
    }

    // Verify ABI v1 discovery.
    let mut abi_info = UserAbiInfo {
        size: 16,
        version: ABI_VERSION_1,
        features: 0,
    };
    if sys_abi_info(&mut abi_info).is_err()
        || abi_info.size != 16
        || abi_info.version != ABI_VERSION_1
    {
        sys_proc_exit(4);
    }

    // Emit initial Capability-protected startup evidence through the Kernel sink.
    if sys_diag_write(
        boot.diag_handle,
        boot.diag_cap,
        b"wp11-diag-service-started",
    )
    .is_err()
    {
        sys_proc_exit(5);
    }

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

    for iter in 0..MAX_SERVICE_REQUESTS {
        // Wait until the IPC Channel has a readable request (cond = 0).
        if sys_ipc_wait(
            boot.ipc_ep_handle,
            boot.ipc_ep_cap,
            WAIT_COND_READABLE,
            (iter as u64) + 1,
            0,
        ) != Ok(1)
        {
            sys_proc_exit(10);
        }

        let _rx_bytes = match sys_ipc_recv(boot.ipc_ep_handle, boot.ipc_ep_cap, &mut rx) {
            Ok(n) => n as usize,
            Err(ERR_WOULD_BLOCK) => continue,
            Err(_) => sys_proc_exit(11),
        };
        let rx_len = (rx.payload_len as usize).min(MAX_ABI_INLINE_PAYLOAD);
        let msg_slice = &rx.payload[..rx_len];

        let mut resp_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let mut effect_committed = false;
        let mut should_shutdown = false;

        let (resp_op, resp_flags, resp_req_id, resp_status, resp_detail) =
            match decode_request(msg_slice) {
                Err(dec_err) => (
                    if is_supported_op(dec_err.op()) {
                        dec_err.op()
                    } else {
                        0
                    },
                    DIAG_RESP_FLAG_NONE,
                    dec_err.request_id(),
                    dec_err.status(),
                    0,
                ),
                Ok(req) => match req.header.op {
                    DIAG_OP_PING => (
                        DIAG_OP_PING,
                        DIAG_RESP_FLAG_NONE,
                        req.header.request_id,
                        DIAG_STATUS_OK,
                        0,
                    ),
                    DIAG_OP_WRITE => {
                        let cap_to_use = if (req.header.flags & DIAG_REQ_FLAG_USE_FORGED_CAP) != 0 {
                            boot.diag_cap ^ 1
                        } else {
                            boot.diag_cap
                        };
                        match sys_diag_write(boot.diag_handle, cap_to_use, req.payload) {
                            Ok(written) => {
                                effect_committed = true;
                                (
                                    DIAG_OP_WRITE,
                                    DIAG_RESP_FLAG_EFFECT_COMMITTED,
                                    req.header.request_id,
                                    DIAG_STATUS_OK,
                                    written as u32,
                                )
                            }
                            Err(err @ (ERR_PERM_DENIED | ERR_DOMAIN_MISMATCH)) => (
                                DIAG_OP_WRITE,
                                DIAG_RESP_FLAG_NONE,
                                req.header.request_id,
                                DIAG_STATUS_DENIED,
                                err as u32,
                            ),
                            Err(err) => (
                                DIAG_OP_WRITE,
                                DIAG_RESP_FLAG_NONE,
                                req.header.request_id,
                                DIAG_STATUS_OP_FAILED,
                                err as u32,
                            ),
                        }
                    }
                    DIAG_OP_PROBE_DENIED => {
                        // Exercise real Kernel authorization enforcement: valid Handle, forged Cap token.
                        match sys_diag_write(boot.diag_handle, boot.diag_cap ^ 1, req.payload) {
                            Ok(_) => (
                                DIAG_OP_PROBE_DENIED,
                                DIAG_RESP_FLAG_EFFECT_COMMITTED,
                                req.header.request_id,
                                DIAG_STATUS_OP_FAILED,
                                0,
                            ),
                            Err(err @ (ERR_PERM_DENIED | ERR_DOMAIN_MISMATCH)) => (
                                DIAG_OP_PROBE_DENIED,
                                DIAG_RESP_FLAG_NONE,
                                req.header.request_id,
                                DIAG_STATUS_DENIED,
                                err as u32,
                            ),
                            Err(err) => (
                                DIAG_OP_PROBE_DENIED,
                                DIAG_RESP_FLAG_NONE,
                                req.header.request_id,
                                DIAG_STATUS_OP_FAILED,
                                err as u32,
                            ),
                        }
                    }
                    DIAG_OP_SHUTDOWN => {
                        should_shutdown = true;
                        (
                            DIAG_OP_SHUTDOWN,
                            DIAG_RESP_FLAG_NONE,
                            req.header.request_id,
                            DIAG_STATUS_OK,
                            0,
                        )
                    }
                    _ => (
                        req.header.op,
                        DIAG_RESP_FLAG_NONE,
                        req.header.request_id,
                        DIAG_STATUS_MALFORMED,
                        0,
                    ),
                },
            };

        let resp_len = encode_response(
            resp_op,
            resp_flags,
            resp_req_id,
            resp_status,
            resp_detail,
            &mut resp_buf,
        );
        let mut send_req = UserIpcSendReq {
            size: 192,
            version: ABI_VERSION_1,
            flags: 0,
            payload_len: resp_len as u32,
            msg_tag: (resp_req_id as u64) | (1u64 << 32),
            request_cookie: (iter as u64) + 100,
            deadline_ns: 0,
            cap_handle: 0,
            cap_token: 0,
            transfer_mode: 0,
            reserved: 0,
            payload: resp_buf,
        };
        let mut comp_tok = UserCompletionToken {
            size: 24,
            version: ABI_VERSION_1,
            token_lo: 0,
            token_hi: 0,
        };
        send_req.payload_len = resp_len as u32;
        if sys_ipc_send(
            boot.ipc_ep_handle,
            boot.ipc_ep_cap,
            &send_req,
            &mut comp_tok,
        )
        .is_err()
        {
            if effect_committed {
                sys_proc_exit(EXIT_RESP_SEND_AFTER_COMMIT);
            }
            sys_proc_exit(EXIT_RESP_SEND_FAILED);
        }

        if should_shutdown {
            let _ = sys_diag_write(
                boot.diag_handle,
                boot.diag_cap,
                b"wp11-diag-service-exiting",
            );
            sys_proc_exit(0);
        }
    }

    // Reached bounded request limit cleanly.
    sys_proc_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    sys_proc_exit(255);
}
