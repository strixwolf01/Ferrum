// SPDX-License-Identifier: GPL-2.0-or-later

//! Experimental public syscall ABI `v1` re-exports from `ferrum-abi` plus
//! Kernel-private Handle/Capability token scalar encoding.

pub use ferrum_abi::syscall::{
    ABI_OK, ABI_VERSION_1, COMPLETION_OUTCOME_CANCELLED, COMPLETION_OUTCOME_COMPLETED,
    COMPLETION_OUTCOME_FAILED, COMPLETION_OUTCOME_PEER_LOST, COMPLETION_OUTCOME_PENDING,
    COMPLETION_OUTCOME_TIMED_OUT, ERR_ALREADY_TERMINAL, ERR_CAPACITY_EXCEEDED, ERR_DOMAIN_CLOSING,
    ERR_DOMAIN_MISMATCH, ERR_INTERNAL, ERR_INVALID_ARG, ERR_OVERFLOW, ERR_PERM_DENIED,
    ERR_QUIESCENCE_PENDING, ERR_STALE_COMPLETION, ERR_UNKNOWN_SYSCALL, ERR_USER_COPY_FAULT,
    ERR_WOULD_BLOCK, IPC_POLL_FLAG_CONSUME, IPC_RECV_FLAG_RETRY_PENDING, IPC_REQ_FLAG_HAS_CAP,
    IPC_REQ_FLAG_HAS_DEADLINE, IPC_REQ_SUPPORTED_FLAGS, IPC_SEND_FLAG_RETRIEVE_PENDING,
    IPC_TRANSFER_MODE_DERIVE, IPC_TRANSFER_MODE_MOVE, IPC_TRANSFER_MODE_NONE,
    MAX_ABI_INLINE_PAYLOAD, MAX_DIAG_WRITE_LEN, SYS_ABI_INFO, SYS_DIAG_WRITE, SYS_HANDLE_CLOSE,
    SYS_IPC_CANCEL, SYS_IPC_POLL_COMPLETION, SYS_IPC_RECV, SYS_IPC_SEND, SYS_IPC_WAIT,
    SYS_PROC_EXIT, SYS_THREAD_EXIT, SYSCALL_COUNT, UserAbiInfo, UserBootInfo,
    UserCompletionOutcome, UserCompletionToken, UserIpcRecvRes, UserIpcSendReq,
    WAIT_COND_COMPLETION, WAIT_COND_READABLE, WAIT_COND_WRITABLE, validate_boot_info,
    validate_completion_token, validate_ipc_send_req,
};

/// Packs an opaque `HandleToken` into a public `u64` scalar (Kernel-internal encoding).
pub const fn pack_handle(domain_id: u32, slot_idx: u16, generation: u32) -> u64 {
    ((generation as u64) << 32) | (((domain_id & 0xFFFF) as u64) << 16) | (slot_idx as u64)
}

/// Unpacks a public `u64` scalar into `(domain_id, slot_idx, generation)` (Kernel-internal encoding).
pub const fn unpack_handle(raw: u64) -> (u32, u16, u32) {
    let slot_idx = (raw & 0xFFFF) as u16;
    let domain_id = ((raw >> 16) & 0xFFFF) as u32;
    let generation = (raw >> 32) as u32;
    (domain_id, slot_idx, generation)
}
