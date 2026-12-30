// SPDX-License-Identifier: GPL-2.0-or-later

//! Syscall ABI `v1`, fault-contained user-copy, completion-token authority, and
//! dispatch (`WP-10`, `WP-10-DESIGN.md`).

pub mod abi;
pub mod completion;
pub mod dispatch;
pub mod entry;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wp11_tests;

use crate::cap::{
    CapError, CapScope, HandleToken, MAX_CAPS_PER_DOMAIN, MAX_HANDLES_PER_DOMAIN, RIGHT_READ,
    RIGHT_USE, RIGHT_WRITE, ResourceAuditEffect, ResourceIdentity, ResourceKind, ResourceRights,
    RevocationAuthority, TransferCoordinator, TransferMode,
};
use crate::domain::{DomainManager, ManagedDomainId};
use crate::ipc::{
    CompletionOutcome, DeliveredMessage, EndpointAuth, EndpointId, IPC_FLAG_HAS_CAP,
    IPC_FLAG_HAS_DEADLINE, IpcError, IpcManager, IpcMessage, IpcWaitCondition,
};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::sync::check_may_user_copy;
use crate::vmm::VmmError;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::vmm::{AddressSpacePin, VmmManager};

pub use abi::*;
pub use completion::{
    CompletionEntryState, CompletionLeaseToken, DomainRecvRecoveryTable,
    MAX_PENDING_RECV_DELIVERIES, MAX_USER_COMPLETION_ENTRIES, RecvDeliveryState, RecvLeaseToken,
    UserCompletionTable,
};
pub use dispatch::{
    ExceptionDisposition, SyscallCaller, SyscallFlow, SyscallManagers, SyscallOutcome,
    classify_exception_mode, dispatch_syscall, terminate_user_process,
};
pub use entry::{ReturnPath, SyscallFrame, classify_return_path, sanitize_user_rflags};

pub const DIAG_SINK_ID: u64 = 1;
pub const DIAG_SINK_GEN: u32 = 1;

pub static USER_COMPLETIONS: UserCompletionTable = UserCompletionTable::new();
pub static DOMAIN_RECV_RECOVERY: DomainRecvRecoveryTable = DomainRecvRecoveryTable::new();

#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
unsafe extern "C" {
    pub fn _syscall_entry();
    pub fn _user_thread_enter(frame_ptr: *const SyscallFrame) -> !;
    pub fn _user_copy_bytes(
        dst: *mut u8,
        src: *const u8,
        len: usize,
        fault_start: u64,
        fault_end: u64,
    ) -> u64;
    pub static _user_copy_insn_start: u8;
    pub static _user_copy_insn_end: u8;
}

/// Checks whether a `#PF` originates inside `_user_copy_bytes` within the exact
/// pinned user range (`CR2` validated; unexpected Kernel faults remain fatal).
#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
pub fn try_recover_user_copy_pf(
    frame: &mut crate::arch::x86_64::idt::ExceptionFrame,
    cr2: u64,
) -> bool {
    use crate::arch::x86_64::cpu_local::cpu_local_mut;
    use crate::arch::x86_64::gdt_tss::KERNEL_CODE_SELECTOR;

    if frame.cs != (KERNEL_CODE_SELECTOR as u64) {
        return false;
    }
    // Reject user-mode bit (U=1, bit 2) or reserved-bit violation (RSVD=1, bit 3).
    if (frame.error_code & ((1 << 2) | (1 << 3))) != 0 {
        return false;
    }
    // SAFETY: Running on single-core BSP exception entry with IF=0 and Kernel GS active.
    let local = unsafe { cpu_local_mut() };
    if local.user_copy_active == 0 {
        return false;
    }
    let insn_start = core::ptr::addr_of!(_user_copy_insn_start) as u64;
    let insn_end = core::ptr::addr_of!(_user_copy_insn_end) as u64;
    if frame.rip < insn_start || frame.rip >= insn_end {
        return false;
    }
    if cr2 < local.user_copy_start || cr2 >= local.user_copy_end {
        return false;
    }
    local.user_copy_active = 0;
    frame.rip = local.user_copy_landing_rip;
    frame.rax = 1;
    true
}

/// Fault-contained copy from user memory (`pin -> drop lock -> copy -> unpin`).
#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
pub fn copy_from_user(
    vmm: &mut VmmManager,
    as_pin: &AddressSpacePin,
    user_src: u64,
    dst: &mut [u8],
) -> Result<(), u64> {
    check_may_user_copy().map_err(|_| ERR_INTERNAL)?;
    let copy_pin = vmm
        .pin_user_copy_range_by_pin(as_pin, user_src, dst.len(), false)
        .map_err(map_vmm_err)?;
    // SAFETY: User pages are pinned and `copy_from_user` runs via `_user_copy_bytes`.
    let fault = unsafe {
        _user_copy_bytes(
            dst.as_mut_ptr(),
            user_src as *const u8,
            dst.len(),
            copy_pin.start(),
            copy_pin.end(),
        )
    };
    let unpin_res = vmm.unpin_user_copy_range(copy_pin);
    if fault != 0 {
        return Err(ERR_USER_COPY_FAULT);
    }
    unpin_res.map_err(|_| ERR_INTERNAL)
}

/// Fault-contained copy to user memory (`pin -> drop lock -> copy -> unpin`).
#[cfg(all(target_arch = "x86_64", target_os = "none", feature = "kernel-image"))]
pub fn copy_to_user(
    vmm: &mut VmmManager,
    as_pin: &AddressSpacePin,
    user_dst: u64,
    src: &[u8],
) -> Result<(), u64> {
    check_may_user_copy().map_err(|_| ERR_INTERNAL)?;
    let copy_pin = vmm
        .pin_user_copy_range_by_pin(as_pin, user_dst, src.len(), true)
        .map_err(map_vmm_err)?;
    // SAFETY: User pages are pinned and writable; copy runs via `_user_copy_bytes`.
    let fault = unsafe {
        _user_copy_bytes(
            user_dst as *mut u8,
            src.as_ptr(),
            src.len(),
            copy_pin.start(),
            copy_pin.end(),
        )
    };
    let unpin_res = vmm.unpin_user_copy_range(copy_pin);
    if fault != 0 {
        return Err(ERR_USER_COPY_FAULT);
    }
    unpin_res.map_err(|_| ERR_INTERNAL)
}

pub fn map_vmm_err(e: VmmError) -> u64 {
    match e {
        VmmError::UserCopyInvalidRange | VmmError::InvalidRange | VmmError::ArithmeticOverflow => {
            ERR_INVALID_ARG
        }
        VmmError::UserCopyPermissionDenied => ERR_PERM_DENIED,
        VmmError::UserCopyUnmapped => ERR_USER_COPY_FAULT,
        VmmError::UserCopyPinExhausted => ERR_CAPACITY_EXCEEDED,
        VmmError::AddressSpaceClosing => ERR_DOMAIN_CLOSING,
        _ => ERR_INTERNAL,
    }
}

/// Kernel diagnostic sink resource identity (`ResourceKind::DiagnosticSink = 7`).
pub const fn diagnostic_sink_identity() -> ResourceIdentity {
    ResourceIdentity::new(ResourceKind::DiagnosticSink, DIAG_SINK_ID, DIAG_SINK_GEN)
}

/// Resolves opaque user `(handle_u64, cap_u64)` scalars into WP-07 tokens without
/// exposing Rust struct layouts in the ABI.
pub fn unpack_handle_token(dom: ManagedDomainId, raw: u64) -> Result<HandleToken, u64> {
    let (dom_part, slot_idx, generation) = unpack_handle(raw);
    if generation == 0 {
        return Err(ERR_INVALID_ARG);
    }
    if dom_part != (dom.domain_id().0 & 0xFFFF) {
        return Err(ERR_DOMAIN_MISMATCH);
    }
    if (slot_idx as usize) >= MAX_HANDLES_PER_DOMAIN {
        return Err(ERR_PERM_DENIED);
    }
    Ok(HandleToken {
        domain_id: dom.domain_id(),
        slot_idx,
        generation,
    })
}

pub fn unpack_cap_token(dom: ManagedDomainId, raw: u64) -> Result<crate::cap::CapToken, u64> {
    let (dom_part, slot_idx, generation) = unpack_handle(raw);
    if generation == 0 {
        return Err(ERR_INVALID_ARG);
    }
    if dom_part != (dom.domain_id().0 & 0xFFFF) {
        return Err(ERR_DOMAIN_MISMATCH);
    }
    if (slot_idx as usize) >= MAX_CAPS_PER_DOMAIN {
        return Err(ERR_PERM_DENIED);
    }
    Ok(crate::cap::CapToken {
        domain_id: dom.domain_id(),
        slot_idx,
        generation,
    })
}

pub fn pack_handle_token(tok: HandleToken) -> u64 {
    pack_handle(tok.domain_id.0, tok.slot_idx, tok.generation)
}

pub fn pack_cap_token(tok: crate::cap::CapToken) -> u64 {
    pack_handle(tok.domain_id.0, tok.slot_idx, tok.generation)
}

/// Pure outcome code mapping for `UserCompletionOutcome`.
pub const fn completion_outcome_code(o: Option<CompletionOutcome>) -> u32 {
    match o {
        None => 0,
        Some(CompletionOutcome::Completed) => 1,
        Some(CompletionOutcome::Cancelled) => 2,
        Some(CompletionOutcome::TimedOut) => 3,
        Some(CompletionOutcome::PeerLost) => 4,
        Some(CompletionOutcome::Failed) => 5,
    }
}

/// Validates and commits `SYS_DIAG_WRITE` through WP-07 `DomainAuthority::commit_effect`.
pub fn exec_diag_write(
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    caller_dom: ManagedDomainId,
    handle_raw: u64,
    cap_raw: u64,
    staged_bytes: &[u8],
    sink: &mut (impl FnMut(&[u8]) + ?Sized),
) -> Result<usize, u64> {
    if staged_bytes.len() > MAX_ABI_INLINE_PAYLOAD {
        return Err(ERR_INVALID_ARG);
    }
    let handle = unpack_handle_token(caller_dom, handle_raw)?;
    let cap = unpack_cap_token(caller_dom, cap_raw)?;
    let lease = domains
        .lookup_lease(caller_dom, handle)
        .map_err(|_| ERR_PERM_DENIED)?;
    let req_rights = ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE)
        .map_err(|_| ERR_INTERNAL)?;
    let mut effect = ResourceAuditEffect;
    let res = domains.commit_effect(
        revocation,
        caller_dom,
        handle,
        cap,
        &lease,
        diagnostic_sink_identity(),
        req_rights,
        &CapScope::Full,
        &mut effect,
    );
    let _ = domains.release_lease(revocation, caller_dom, lease);
    match res {
        Ok(_) => {
            sink(staged_bytes);
            Ok(staged_bytes.len())
        }
        Err(crate::domain::DomainError::Cap(CapError::WrongDomain)) => Err(ERR_DOMAIN_MISMATCH),
        Err(_) => Err(ERR_PERM_DENIED),
    }
}

/// Explicit error precedence helper: primary operation error > deferred lease-release error.
/// When `primary` is `Ok(v)` and `rel` is `Err(e)`, surfaces `Err(e)` so release failures
/// are never silently discarded.
#[inline]
pub(crate) fn finish_with_lease_release<T>(
    primary: Result<T, u64>,
    rel: Result<(), u64>,
) -> Result<T, u64> {
    match primary {
        Ok(v) => rel.map(|()| v),
        Err(e) => Err(e),
    }
}

/// Executes `SYS_IPC_POLL_COMPLETION` with copy-out-before-consume semantics.
pub fn exec_ipc_poll_completion(
    table: &UserCompletionTable,
    ipc: &IpcManager,
    caller_dom: ManagedDomainId,
    tok: &UserCompletionToken,
    flags: u64,
    mut write_outcome: impl FnMut(&UserCompletionOutcome) -> Result<(), u64>,
) -> Result<u64, u64> {
    if (flags & !IPC_POLL_FLAG_CONSUME) != 0 {
        return Err(ERR_INVALID_ARG);
    }
    let lease = table.with_table(|t| t.resolve_and_lease(caller_dom, tok))??;
    let Some(internal) = lease.internal_token else {
        let rel_res = table.release_op_lease_or_defer(lease);
        return finish_with_lease_release(Err(ERR_STALE_COMPLETION), rel_res);
    };
    let polled = match ipc.poll_completion(internal) {
        Ok(p) => p,
        Err(e) => {
            let rel_res = table.release_op_lease_or_defer(lease);
            return finish_with_lease_release(Err(completion::map_ipc_err(e)), rel_res);
        }
    };
    let Some(outcome) = polled else {
        let rel_res = table.release_op_lease_or_defer(lease);
        return finish_with_lease_release(Ok(0), rel_res);
    };

    let out = UserCompletionOutcome {
        size: 16,
        version: ABI_VERSION_1,
        outcome_code: completion_outcome_code(Some(outcome)),
        reserved: 0,
    };
    // Copy out BEFORE consuming so a copy-out fault never loses a terminal completion.
    if let Err(err) = write_outcome(&out) {
        let rel_res = table.release_op_lease_or_defer(lease);
        return finish_with_lease_release(Err(err), rel_res);
    }
    if (flags & IPC_POLL_FLAG_CONSUME) == 0 {
        let rel_res = table.release_op_lease_or_defer(lease);
        return finish_with_lease_release(Ok(1), rel_res);
    }
    let claimed_internal = match table.with_table(|t| t.claim_consume(&lease)) {
        Ok(Ok(it)) => it,
        Ok(Err(e)) | Err(e) => {
            let rel_res = table.release_op_lease_or_defer(lease);
            return finish_with_lease_release(Err(e), rel_res);
        }
    };
    match ipc.consume_completion(claimed_internal) {
        Ok(_) => {
            let fin_res = table.finish_consume_or_defer(lease, false);
            finish_with_lease_release(Ok(1), fin_res)
        }
        Err(IpcError::AlreadyTerminal)
        | Err(IpcError::StaleCompletion)
        | Err(IpcError::NotFound) => {
            let fin_res = table.finish_consume_or_defer(lease, false);
            finish_with_lease_release(Err(ERR_STALE_COMPLETION), fin_res)
        }
        Err(e) => {
            let fin_res = table.finish_consume_or_defer(lease, true);
            finish_with_lease_release(Err(completion::map_ipc_err(e)), fin_res)
        }
    }
}

/// Executes `SYS_IPC_CANCEL` using the same Domain-scoped `UserCompletionTable` rules.
#[allow(clippy::too_many_arguments)]
pub fn exec_ipc_cancel(
    table: &UserCompletionTable,
    domains: &DomainManager,
    coord: &TransferCoordinator,
    revocation: &RevocationAuthority,
    ipc: &IpcManager,
    threads: &crate::thread::ThreadManager,
    sched: &crate::sched::Scheduler,
    caller_dom: ManagedDomainId,
    tok: &UserCompletionToken,
) -> Result<(), u64> {
    let lease = table.with_table(|t| t.resolve_and_lease(caller_dom, tok))??;
    let Some(internal) = lease.internal_token else {
        let rel_res = table.release_op_lease_or_defer(lease);
        return finish_with_lease_release(Err(ERR_STALE_COMPLETION), rel_res);
    };
    let res = ipc
        .cancel_submission(Some(domains), Some(coord), Some(revocation), internal)
        .map_err(completion::map_ipc_err);
    let wake_res = if res.is_ok() {
        ipc.wake_completion_waiters(internal, threads, sched)
            .map_err(completion::map_ipc_err)
            .map(|_| ())
    } else {
        Ok(())
    };
    let rel_res = table.release_op_lease_or_defer(lease);
    finish_with_lease_release(res.and(wake_res), rel_res)
}

/// Helper to build a WP-09 `EndpointAuth` from unpacked user Handle+Cap scalars.
pub fn with_endpoint_auth<R>(
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    caller_dom: ManagedDomainId,
    ep_handle_raw: u64,
    ep_cap_raw: u64,
    required_rights: u32,
    f: impl FnOnce(&EndpointAuth<'_>, EndpointId) -> Result<R, u64>,
) -> Result<R, u64> {
    let handle = unpack_handle_token(caller_dom, ep_handle_raw)?;
    let cap = unpack_cap_token(caller_dom, ep_cap_raw)?;
    let lease = domains
        .lookup_lease(caller_dom, handle)
        .map_err(|_| ERR_PERM_DENIED)?;
    let out = (|| {
        if (handle.slot_idx as usize) >= MAX_HANDLES_PER_DOMAIN
            || (cap.slot_idx as usize) >= MAX_CAPS_PER_DOMAIN
        {
            return Err(ERR_PERM_DENIED);
        }
        let res_id = domains
            .authority(caller_dom)
            .map_err(|_| ERR_INTERNAL)?
            .with_inner(|inner| {
                let h_slot = inner.handles.slot_ref(handle.slot_idx as usize);
                if h_slot.generation != handle.generation {
                    return Err(ERR_PERM_DENIED);
                }
                let c_slot = inner.caps.slot_ref(cap.slot_idx as usize);
                if c_slot.generation != cap.generation {
                    return Err(ERR_PERM_DENIED);
                }
                if c_slot.resource.kind != ResourceKind::Endpoint {
                    return Err(ERR_PERM_DENIED);
                }
                if (c_slot.rights.bits() & required_rights) != required_rights {
                    return Err(ERR_PERM_DENIED);
                }
                Ok(c_slot.resource)
            })
            .map_err(|_| ERR_INTERNAL)??;
        let ep_id = EndpointId::from_resource_identity(res_id, caller_dom.domain_id())
            .ok_or(ERR_INVALID_ARG)?;
        let auth = EndpointAuth {
            domain: caller_dom,
            endpoint: ep_id,
            handle,
            cap,
            lease: &lease,
        };
        f(&auth, ep_id)
    })();
    let _ = domains.release_lease(revocation, caller_dom, lease);
    out
}

/// Converts a `UserIpcSendReq` into an `IpcMessage` + optional deadline/transfer mode tag.
///
/// Mode `1` resolves directly to `TransferMode::Move`. Mode `2` (`Derive`) requires
/// caller-validated attenuated rights/scope supplied by the syscall dispatch path.
pub fn decode_ipc_send_msg(
    req: &UserIpcSendReq,
    derive_spec: Option<(ResourceRights, CapScope)>,
) -> Result<(IpcMessage, Option<u64>, Option<TransferMode>), u64> {
    validate_ipc_send_req(req)?;
    let mut ipc_flags = 0u16;
    if (req.flags & IPC_REQ_FLAG_HAS_CAP) != 0 {
        ipc_flags |= IPC_FLAG_HAS_CAP;
    }
    let deadline = if (req.flags & IPC_REQ_FLAG_HAS_DEADLINE) != 0 {
        ipc_flags |= IPC_FLAG_HAS_DEADLINE;
        Some(req.deadline_ns)
    } else {
        None
    };
    let mode = match req.transfer_mode {
        0 => None,
        1 => Some(TransferMode::Move),
        2 => {
            let (rights, scope) = derive_spec.ok_or(ERR_INVALID_ARG)?;
            Some(TransferMode::Derive { rights, scope })
        }
        _ => return Err(ERR_INVALID_ARG),
    };
    let msg = IpcMessage::from_slice(
        1,
        ipc_flags,
        req.msg_tag,
        &req.payload[..req.payload_len as usize],
    )
    .map_err(|_| ERR_INVALID_ARG)?;
    Ok((msg, deadline, mode))
}

/// Converts a WP-09 `DeliveredMessage` into the public `UserIpcRecvRes` ABI layout.
pub fn encode_ipc_recv_res(d: &DeliveredMessage) -> UserIpcRecvRes {
    let mut res = UserIpcRecvRes {
        size: 192,
        version: ABI_VERSION_1,
        flags: if d.transferred_cap.is_some() {
            IPC_REQ_FLAG_HAS_CAP
        } else {
            0
        },
        payload_len: d.payload_len as u32,
        msg_tag: d.header.correlation_id,
        accepted_seq: d.accepted_seq,
        transferred_handle: d
            .transferred_cap
            .map(|tc| pack_handle_token(tc.handle))
            .unwrap_or(0),
        transferred_cap: d
            .transferred_cap
            .map(|tc| pack_cap_token(tc.cap))
            .unwrap_or(0),
        reserved0: 0,
        reserved1: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    let n = d.payload_len.min(MAX_ABI_INLINE_PAYLOAD);
    res.payload[..n].copy_from_slice(&d.payload[..n]);
    res
}

/// Parses `SYS_IPC_WAIT` condition scalar (`0 = Readable, 1 = Writable, 2 = Completion`).
pub const fn decode_wait_condition(raw: u64) -> Result<IpcWaitCondition, u64> {
    match raw {
        0 => Ok(IpcWaitCondition::Readable),
        1 => Ok(IpcWaitCondition::Writable),
        2 => Ok(IpcWaitCondition::Completion),
        _ => Err(ERR_INVALID_ARG),
    }
}

/// Converts an [`ferrum_abi::AbiPod`] struct into its exact wire byte slice.
pub fn struct_as_bytes<T: ferrum_abi::AbiPod>(val: &T) -> &[u8] {
    ferrum_abi::as_bytes(val)
}

/// Copies a staged byte slice into an [`ferrum_abi::AbiPod`] struct.
pub fn bytes_as_struct<T: ferrum_abi::AbiPod>(bytes: &[u8]) -> Result<T, u64> {
    ferrum_abi::from_bytes(bytes)
}

/// Unused-right helper for re-exports.
pub const IPC_RIGHT_READ: u32 = RIGHT_USE | RIGHT_READ;
pub const IPC_RIGHT_WRITE: u32 = RIGHT_USE | RIGHT_WRITE;
