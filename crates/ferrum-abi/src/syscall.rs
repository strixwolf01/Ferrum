// SPDX-License-Identifier: GPL-2.0-or-later

//! Experimental public syscall ABI `v1` wire definitions and pure validators.
//!
//! Layout, size, alignment, and every field offset are pinned by compile-time assertions.

use crate::{AbiPod, private};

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
/// Matches the Kernel `SYS_DIAG_WRITE` inline copy bound (`MAX_ABI_INLINE_PAYLOAD`).
pub const MAX_DIAG_WRITE_LEN: usize = MAX_ABI_INLINE_PAYLOAD;

/// `SYS_IPC_WAIT` condition scalars (single source of truth across Kernel and Userspace).
pub const WAIT_COND_READABLE: u64 = 0;
pub const WAIT_COND_WRITABLE: u64 = 1;
pub const WAIT_COND_COMPLETION: u64 = 2;

/// `UserIpcSendReq.transfer_mode` scalars.
pub const IPC_TRANSFER_MODE_NONE: u32 = 0;
pub const IPC_TRANSFER_MODE_MOVE: u32 = 1;
pub const IPC_TRANSFER_MODE_DERIVE: u32 = 2;

/// `UserCompletionOutcome.outcome_code` scalars.
pub const COMPLETION_OUTCOME_PENDING: u32 = 0;
pub const COMPLETION_OUTCOME_COMPLETED: u32 = 1;
pub const COMPLETION_OUTCOME_CANCELLED: u32 = 2;
pub const COMPLETION_OUTCOME_TIMED_OUT: u32 = 3;
pub const COMPLETION_OUTCOME_PEER_LOST: u32 = 4;
pub const COMPLETION_OUTCOME_FAILED: u32 = 5;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserAbiInfo {
    pub size: u32,
    pub version: u32,
    pub features: u64,
}

const _: () = assert!(core::mem::size_of::<UserAbiInfo>() == 16);
const _: () = assert!(core::mem::align_of::<UserAbiInfo>() == 8);
const _: () = assert!(core::mem::offset_of!(UserAbiInfo, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserAbiInfo, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserAbiInfo, features) == 8);

impl private::Sealed for UserAbiInfo {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 16 bytes (zero padding).
unsafe impl AbiPod for UserAbiInfo {}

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
const _: () = assert!(core::mem::offset_of!(UserBootInfo, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, abi_version) == 8);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, flags) == 12);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_handle) == 16);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, diag_cap) == 24);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, ipc_ep_handle) == 32);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, ipc_ep_cap) == 40);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, heap_base) == 48);
const _: () = assert!(core::mem::offset_of!(UserBootInfo, reserved) == 56);

impl private::Sealed for UserBootInfo {}
// SAFETY: `#[repr(C, align(16))]` with packed integer fields totaling 64 bytes (zero padding).
unsafe impl AbiPod for UserBootInfo {}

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
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, token_lo) == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionToken, token_hi) == 16);

impl private::Sealed for UserCompletionToken {}
// SAFETY: `#[repr(C)]` with packed integer fields totaling 24 bytes (zero padding).
unsafe impl AbiPod for UserCompletionToken {}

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
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, outcome_code) == 8);
const _: () = assert!(core::mem::offset_of!(UserCompletionOutcome, reserved) == 12);

impl private::Sealed for UserCompletionOutcome {}
// SAFETY: `#[repr(C, align(8))]` with packed integer fields totaling 16 bytes (zero padding).
unsafe impl AbiPod for UserCompletionOutcome {}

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
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, flags) == 8);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, payload_len) == 12);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, msg_tag) == 16);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, request_cookie) == 24);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, deadline_ns) == 32);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, cap_handle) == 40);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, cap_token) == 48);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, transfer_mode) == 56);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, reserved) == 60);
const _: () = assert!(core::mem::offset_of!(UserIpcSendReq, payload) == 64);

impl private::Sealed for UserIpcSendReq {}
// SAFETY: `#[repr(C)]` with packed integer/byte fields totaling 192 bytes (zero padding).
unsafe impl AbiPod for UserIpcSendReq {}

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
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, size) == 0);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, version) == 4);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, flags) == 8);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, payload_len) == 12);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, msg_tag) == 16);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, accepted_seq) == 24);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, transferred_handle) == 32);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, transferred_cap) == 40);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, reserved0) == 48);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, reserved1) == 56);
const _: () = assert!(core::mem::offset_of!(UserIpcRecvRes, payload) == 64);

impl private::Sealed for UserIpcRecvRes {}
// SAFETY: `#[repr(C)]` with packed integer/byte fields totaling 192 bytes (zero padding).
unsafe impl AbiPod for UserIpcRecvRes {}

pub const fn validate_boot_info(info: &UserBootInfo) -> Result<(), u64> {
    if info.size != 64 || info.version != ABI_VERSION_1 || info.abi_version != ABI_VERSION_1 {
        return Err(ERR_INVALID_ARG);
    }
    Ok(())
}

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
    if req.transfer_mode > IPC_TRANSFER_MODE_DERIVE {
        return Err(ERR_INVALID_ARG);
    }
    Ok(())
}
