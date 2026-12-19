// SPDX-License-Identifier: GPL-2.0-or-later

//! Experimental public syscall ABI `v1` definitions and validators (`WP-10-DESIGN.md` §7).
//!
//! No internal Kernel Rust types or layouts are exposed through this module.

pub const ABI_VERSION_1: u32 = 1;

pub const SYS_ABI_INFO: u64 = 0;
pub const SYS_THREAD_EXIT: u64 = 1;
pub const SYS_PROC_EXIT: u64 = 2;
pub const SYS_HANDLE_CLOSE: u64 = 3;
pub const SYS_DIAG_WRITE: u64 = 4;
pub const SYS_IPC_SEND: u64 = 5;
pub const SYS_IPC_RECV: u64 = 6;
pub const SYS_IPC_POLL_COMPLETION: u64 = 7;
pub const SYS_IPC_WAIT: u64 = 8;
pub const SYS_IPC_CANCEL: u64 = 9;
pub const SYSCALL_COUNT: u64 = 10;

pub const ABI_OK: u64 = 0;
pub const ERR_INVALID_ARG: u64 = 1;
pub const ERR_UNKNOWN_SYSCALL: u64 = 2;
pub const ERR_USER_COPY_FAULT: u64 = 3;
pub const ERR_PERM_DENIED: u64 = 4;
pub const ERR_DOMAIN_MISMATCH: u64 = 5;
pub const ERR_DOMAIN_CLOSING: u64 = 6;
pub const ERR_WOULD_BLOCK: u64 = 7;
pub const ERR_STALE_COMPLETION: u64 = 8;
pub const ERR_ALREADY_TERMINAL: u64 = 9;
pub const ERR_CAPACITY_EXCEEDED: u64 = 10;
pub const ERR_OVERFLOW: u64 = 11;
pub const ERR_QUIESCENCE_PENDING: u64 = 12;
pub const ERR_INTERNAL: u64 = 13;

pub const IPC_POLL_FLAG_CONSUME: u64 = 1 << 0;
pub const IPC_SEND_FLAG_RETRIEVE_PENDING: u64 = 1 << 0;
pub const IPC_RECV_FLAG_RETRY_PENDING: u64 = 1 << 0;

pub const IPC_REQ_FLAG_HAS_CAP: u32 = 1 << 0;
pub const IPC_REQ_FLAG_HAS_DEADLINE: u32 = 1 << 1;
pub const IPC_REQ_SUPPORTED_FLAGS: u32 = IPC_REQ_FLAG_HAS_CAP | IPC_REQ_FLAG_HAS_DEADLINE;

pub const MAX_ABI_INLINE_PAYLOAD: usize = 128;

pub const USER_STACK_TOP: u64 = 0x0000_7FFF_FFFF_0000;
pub const USER_STACK_SIZE: u64 = 16 * 1024;
pub const USER_BOOT_INFO_ADDR: u64 = USER_STACK_TOP - 64;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserAbiInfo {
    pub size: u32,
    pub version: u32,
    pub features: u64,
}

const _: () = assert!(core::mem::size_of::<UserAbiInfo>() == 16);
const _: () = assert!(core::mem::align_of::<UserAbiInfo>() == 8);
const _: () = assert!(core::mem::offset_of!(UserAbiInfo, features) == 8);

#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserBootInfo {
    pub size: u32,
    pub version: u32,
    pub abi_version: u32,
    pub flags: u32,
    pub diag_handle: u64,
    pub diag_cap: u64,
    pub ipc_ep_handle: u64,
    pub ipc_ep_cap: u64,
    pub heap_base: u64,
    pub reserved: u64,
}

const _: () = assert!(core::mem::size_of::<UserBootInfo>() == 64);
const _: () = assert!(core::mem::align_of::<UserBootInfo>() == 16);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, abi_version) == 8);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, flags) == 12);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_handle) == 16);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_cap) == 24);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, ipc_ep_handle) == 32);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, ipc_ep_cap) == 40);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, heap_base) == 48);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, reserved) == 56);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserCompletionToken {
    pub size: u32,
    pub version: u32,
    pub token_lo: u64,
    pub token_hi: u64,
}

const _: () = assert!(core::mem::size_of::<UserCompletionToken>() == 24);
const _: () = assert!(core::mem::align_of::<UserCompletionToken>() == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, token_lo) == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, token_hi) == 16);

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserCompletionOutcome {
    pub size: u32,
    pub version: u32,
    pub outcome_code: u32,
    pub reserved: u32,
}

const _: () = assert!(core::mem::size_of::<UserCompletionOutcome>() == 16);
const _: () = assert!(core::mem::align_of::<UserCompletionOutcome>() == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, outcome_code) == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, reserved) == 12);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserIpcSendReq {
    pub size: u32,
    pub version: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub msg_tag: u64,
    pub request_cookie: u64,
    pub deadline_ns: u64,
    pub cap_handle: u64,
    pub cap_token: u64,
    pub transfer_mode: u32,
    pub reserved: u32,
    pub payload: [u8; MAX_ABI_INLINE_PAYLOAD],
}

const _: () = assert!(core::mem::size_of::<UserIpcSendReq>() == 192);
const _: () = assert!(core::mem::align_of::<UserIpcSendReq>() == 8);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, msg_tag) == 16);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, request_cookie) == 24);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, transfer_mode) == 56);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, reserved) == 60);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, payload) == 64);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserIpcRecvRes {
    pub size: u32,
    pub version: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub msg_tag: u64,
    pub accepted_seq: u64,
    pub transferred_handle: u64,
    pub transferred_cap: u64,
    pub reserved0: u64,
    pub reserved1: u64,
    pub payload: [u8; MAX_ABI_INLINE_PAYLOAD],
}

const _: () = assert!(core::mem::size_of::<UserIpcRecvRes>() == 192);
const _: () = assert!(core::mem::align_of::<UserIpcRecvRes>() == 8);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, accepted_seq) == 24);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, transferred_handle) == 32);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, transferred_cap) == 40);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, reserved0) == 48);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, reserved1) == 56);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, payload) == 64);

pub const fn validate_completion_token(tok: &UserCompletionToken) -> Result<(), u64> {
    if tok.size != 24 || tok.version != ABI_VERSION_1 || tok.token_lo == 0 || tok.token_hi == 0 {
        return Err(ERR_INVALID_ARG);
    }
    Ok(())
}

pub const fn validate_ipc_send_req(req: &UserIpcSendReq) -> Result<(), u64> {
    if req.size != 192 || req.version != ABI_VERSION_1 || req.reserved != 0 {
        return Err(ERR_INVALID_ARG);
    }
    if (req.flags & !IPC_REQ_SUPPORTED_FLAGS) != 0 {
        return Err(ERR_INVALID_ARG);
    }
    if (req.payload_len as usize) > MAX_ABI_INLINE_PAYLOAD {
        return Err(ERR_INVALID_ARG);
    }
    if req.transfer_mode > 2 {
        return Err(ERR_INVALID_ARG);
    }
    Ok(())
}

/// Packs an opaque `HandleToken` into a public `u64` scalar (Kernel-internal encoding).
pub const fn pack_handle(domain_id: u32, slot_idx: u16, generation: u32) -> u64 {
    ((generation as u64) << 32) | (((domain_id & 0xFFFF) as u64) << 16) | (slot_idx as u64)
}

pub const fn unpack_handle(raw: u64) -> (u32, u16, u32) {
    let slot_idx = (raw & 0xFFFF) as u16;
    let domain_id = ((raw >> 16) & 0xFFFF) as u32;
    let generation = (raw >> 32) as u32;
    (domain_id, slot_idx, generation)
}
