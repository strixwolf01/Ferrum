// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

//! Standalone `#![no_std]` Ferrum Native Shell Ring 3 binary (`WP-15`, `D-01`–`D-18`).
//!
//! Runs at CPL=3, loaded statically through the existing ELF64 loader. Communicates
//! exclusively over the published experimental `v1` syscall ABI and narrow Console IPC
//! service protocol (`ferrum_abi::console`). Keeps large buffers in static `.bss` so
//! stack consumption stays well within the 16 KiB Ring 3 stack.

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
compile_error!("ferrum-shell must be built for x86_64-unknown-none");

use core::panic::PanicInfo;

use ferrum_abi::console::{
    CONSOLE_MAX_REQ_PAYLOAD, CONSOLE_MSG_KIND_BOOTSTRAP, CONSOLE_OP_CONTROL, CONSOLE_OP_POWER,
    CONSOLE_OP_QUERY, CONSOLE_OP_READ, CONSOLE_OP_SELF_TEST, CONSOLE_OP_SYS_INSPECT,
    CONSOLE_OP_WRITE, CONSOLE_PROTO_MAGIC, CONSOLE_PROTO_VERSION_1, CONSOLE_REQ_FLAG_NONE,
    ConsoleBootstrapCaps, ConsoleControlReq, ConsoleQueryPayload, SHELL_RESULT_FAILED,
    SHELL_RESULT_UNAVAILABLE, TARGET_ALL, decode_console_response_for_request,
    encode_console_request,
};
use ferrum_abi::{as_bytes, from_bytes};
use ferrum_rt::shell::{
    DEFAULT_MAX_IDLE_POLLS, DEFAULT_MAX_SESSION_COMMANDS, ServiceReply, ShellSessionState,
    ShellTransport,
};
use ferrum_rt::{
    ABI_VERSION_1, ERR_WOULD_BLOCK, MAX_ABI_INLINE_PAYLOAD, UserAbiInfo, UserBootInfo,
    UserCompletionOutcome, UserCompletionToken, UserIpcRecvRes, UserIpcSendReq,
    WAIT_COND_COMPLETION, WAIT_COND_READABLE, sys_abi_info, sys_ipc_poll_completion, sys_ipc_recv,
    sys_ipc_send, sys_ipc_wait, sys_proc_exit,
};

/// Static `.bss` buffers to keep Ring 3 stack frames well below 16 KiB.
static mut SESSION: ShellSessionState = ShellSessionState::new();
static mut RX_RES: UserIpcRecvRes = UserIpcRecvRes {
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
static mut SEND_REQ: UserIpcSendReq = UserIpcSendReq {
    size: 192,
    version: ABI_VERSION_1,
    flags: 0,
    payload_len: 0,
    msg_tag: 0,
    request_cookie: 0,
    deadline_ns: 0,
    cap_handle: 0,
    cap_token: 0,
    transfer_mode: 0,
    reserved: 0,
    payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
};

struct IpcShellTransport {
    ep_handle: u64,
    ep_cap: u64,
    caps: ConsoleBootstrapCaps,
    next_id: u32,
    next_cookie: u64,
}

impl IpcShellTransport {
    fn recv_one(&mut self, wait_cookie: u64) -> Result<&UserIpcRecvRes, u32> {
        loop {
            if sys_ipc_wait(
                self.ep_handle,
                self.ep_cap,
                WAIT_COND_READABLE,
                wait_cookie,
                0,
            ) != Ok(1)
            {
                return Err(SHELL_RESULT_FAILED);
            }
            // SAFETY: Single-threaded Ring 3 process owns static `RX_RES`.
            let rx = unsafe { &mut *core::ptr::addr_of_mut!(RX_RES) };
            match sys_ipc_recv(self.ep_handle, self.ep_cap, rx) {
                Ok(_) => return Ok(rx),
                Err(ERR_WOULD_BLOCK) => continue,
                Err(_) => return Err(SHELL_RESULT_FAILED),
            }
        }
    }

    fn consume_send_completion(&mut self, tok: &UserCompletionToken) {
        let mut outcome = UserCompletionOutcome {
            size: 16,
            version: ABI_VERSION_1,
            outcome_code: 0,
            reserved: 0,
        };
        if sys_ipc_poll_completion(tok, &mut outcome, true) == Ok(1) {
            return;
        }
        // Peer may still be finishing ack; wait once on Completion then consume.
        let _ = sys_ipc_wait(
            self.ep_handle,
            self.ep_cap,
            WAIT_COND_COMPLETION,
            tok as *const UserCompletionToken as u64,
            0,
        );
        let _ = sys_ipc_poll_completion(tok, &mut outcome, true);
    }

    fn exchange(
        &mut self,
        op: u16,
        cap_h: u64,
        cap_c: u64,
        target_mask: u32,
        payload: &[u8],
    ) -> Result<ServiceReply, u32> {
        if payload.len() > CONSOLE_MAX_REQ_PAYLOAD {
            return Err(SHELL_RESULT_FAILED);
        }
        let req_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let cookie = self.next_cookie;
        self.next_cookie = self.next_cookie.wrapping_add(1).max(1);

        // SAFETY: Single-threaded Ring 3 process owns static `SEND_REQ`.
        let req = unsafe { &mut *core::ptr::addr_of_mut!(SEND_REQ) };
        let Some(encoded_len) = encode_console_request(
            CONSOLE_PROTO_VERSION_1,
            op,
            CONSOLE_REQ_FLAG_NONE,
            req_id,
            cap_h,
            cap_c,
            target_mask,
            payload,
            &mut req.payload,
        ) else {
            return Err(SHELL_RESULT_FAILED);
        };
        req.payload_len = encoded_len as u32;
        req.msg_tag = req_id as u64;
        req.request_cookie = cookie;

        let mut comp_tok = UserCompletionToken {
            size: 24,
            version: ABI_VERSION_1,
            token_lo: 0,
            token_hi: 0,
        };
        if sys_ipc_send(self.ep_handle, self.ep_cap, req, &mut comp_tok).is_err() {
            return Err(SHELL_RESULT_FAILED);
        }

        let rx = self.recv_one(cookie)?;
        let rx_len = (rx.payload_len as usize).min(MAX_ABI_INLINE_PAYLOAD);
        let decoded = decode_console_response_for_request(&rx.payload[..rx_len], op, req_id)
            .ok_or(SHELL_RESULT_FAILED)?;
        let mut reply =
            ServiceReply::empty(decoded.header.result_class, decoded.header.detail_code);
        reply.flags = decoded.header.flags;
        reply.payload_len = decoded.payload.len();
        reply.payload[..decoded.payload.len()].copy_from_slice(decoded.payload);

        // Always consume our completed send token so bounded IPC completion slots never fill.
        self.consume_send_completion(&comp_tok);
        Ok(reply)
    }
}

impl ShellTransport for IpcShellTransport {
    fn query_console(&mut self) -> Result<ConsoleQueryPayload, u32> {
        let reply = self.exchange(
            CONSOLE_OP_QUERY,
            self.caps.console_query_h,
            self.caps.console_query_c,
            0,
            &[],
        )?;
        if reply.result_class != 0 {
            return Err(reply.result_class);
        }
        from_bytes(reply.payload_slice()).map_err(|_| SHELL_RESULT_FAILED)
    }

    fn write_console(&mut self, text: &[u8]) -> Result<ServiceReply, u32> {
        self.exchange(
            CONSOLE_OP_WRITE,
            self.caps.console_write_h,
            self.caps.console_write_c,
            TARGET_ALL,
            text,
        )
    }

    fn read_console(&mut self, _out: &mut [u8]) -> Result<(usize, u32), u32> {
        let reply = self.exchange(
            CONSOLE_OP_READ,
            self.caps.console_read_h,
            self.caps.console_read_c,
            0,
            &[],
        )?;
        if reply.result_class == SHELL_RESULT_UNAVAILABLE {
            return Ok((0, ferrum_abi::console::READ_STATUS_UNAVAILABLE));
        }
        if reply.result_class != 0 {
            return Err(reply.result_class);
        }
        let n = reply.payload_len.min(_out.len());
        _out[..n].copy_from_slice(&reply.payload[..n]);
        Ok((n, reply.detail_code))
    }

    fn control_console(&mut self, ctrl_op: u16, target_mask: u32) -> Result<ServiceReply, u32> {
        let creq = ConsoleControlReq {
            control_op: ctrl_op,
            reserved: 0,
            target_mask,
            kernel_req_id: 0,
        };
        self.exchange(
            CONSOLE_OP_CONTROL,
            self.caps.console_ctrl_h,
            self.caps.console_ctrl_c,
            target_mask,
            as_bytes(&creq),
        )
    }

    fn sys_inspect(&mut self, sub_op: u16) -> Result<ServiceReply, u32> {
        self.exchange(
            CONSOLE_OP_SYS_INSPECT,
            self.caps.sys_diag_h,
            self.caps.sys_diag_c,
            0,
            &sub_op.to_le_bytes(),
        )
    }

    fn run_self_test(&mut self, test_id: u16) -> Result<ServiceReply, u32> {
        self.exchange(
            CONSOLE_OP_SELF_TEST,
            self.caps.self_test_h,
            self.caps.self_test_c,
            0,
            &test_id.to_le_bytes(),
        )
    }

    fn power_request(&mut self, power_op: u16) -> Result<ServiceReply, u32> {
        self.exchange(
            CONSOLE_OP_POWER,
            self.caps.power_h,
            self.caps.power_c,
            0,
            &power_op.to_le_bytes(),
        )
    }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start(boot_info_ptr: *const UserBootInfo) -> ! {
    if boot_info_ptr.is_null() {
        sys_proc_exit(1);
    }
    // SAFETY: Kernel maps and populates `UserBootInfo` at `boot_info_ptr` before Ring 3 entry.
    let boot = unsafe { &*boot_info_ptr };
    if boot.size != 64 || boot.version != ABI_VERSION_1 || boot.abi_version != ABI_VERSION_1 {
        sys_proc_exit(2);
    }

    // Confirm Ring 3 execution (CPL == 3).
    let cs: u16;
    // SAFETY: Reading CS is unprivileged and non-mutating.
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
    }
    if (cs & 3) != 3 {
        sys_proc_exit(3);
    }

    // Verify ABI v1.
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

    let mut transport = IpcShellTransport {
        ep_handle: boot.ipc_ep_handle,
        ep_cap: boot.ipc_ep_cap,
        caps: ConsoleBootstrapCaps {
            magic: 0,
            version: 0,
            msg_kind: 0,
            flags: 0,
            reserved: 0,
            console_query_h: 0,
            console_query_c: 0,
            console_write_h: 0,
            console_write_c: 0,
            console_read_h: 0,
            console_read_c: 0,
            console_ctrl_h: 0,
            console_ctrl_c: 0,
            sys_diag_h: 0,
            sys_diag_c: 0,
            self_test_h: 0,
            self_test_c: 0,
            power_h: 0,
            power_c: 0,
        },
        next_id: 1,
        next_cookie: 1,
    };

    // Receive initial Domain-local capability bootstrap message.
    let Ok(rx) = transport.recv_one(1) else {
        sys_proc_exit(5);
    };
    let rx_len = (rx.payload_len as usize).min(MAX_ABI_INLINE_PAYLOAD);
    let Ok(bcaps): Result<ConsoleBootstrapCaps, _> = from_bytes(&rx.payload[..rx_len]) else {
        sys_proc_exit(6);
    };
    if bcaps.magic != CONSOLE_PROTO_MAGIC
        || bcaps.version != CONSOLE_PROTO_VERSION_1
        || bcaps.msg_kind != CONSOLE_MSG_KIND_BOOTSTRAP
    {
        sys_proc_exit(7);
    }
    transport.caps = bcaps;

    let has_read_cap = bcaps.console_read_h != 0 && bcaps.console_read_c != 0;
    // SAFETY: Single-threaded Ring 3 process owns static `SESSION`.
    let session = unsafe { &mut *core::ptr::addr_of_mut!(SESSION) };
    let _exit_reason = session.run(
        &mut transport,
        has_read_cap,
        DEFAULT_MAX_SESSION_COMMANDS,
        DEFAULT_MAX_IDLE_POLLS,
    );
    sys_proc_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    sys_proc_exit(255);
}
