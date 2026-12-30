// SPDX-License-Identifier: GPL-2.0-or-later

//! Production ABI `v1` syscall dispatcher for all 10 syscalls (`0..=9`) and
//! Ring 3 exception disposition classification (`WP-10-DESIGN.md` §5, §7, §8, §11).
//!
//! Zero raw user pointers are dereferenced here; every user read and write flows
//! through the caller-supplied `copy_in` / `copy_out` callbacks (which on x86_64
//! bind directly to the pinned, fault-contained `copy_from_user` / `copy_to_user`).

use crate::cap::{CapScope, RevocationAuthority, TransferCoordinator, TransferMode};
use crate::domain::{DomainManager, ManagedDomainId};
use crate::ipc::{IpcManager, IpcWaitResult};
use crate::proc::{ProcessId, ProcessManager};
use crate::sched::{Scheduler, SwitchPlan};
use crate::sync::WaitQueue;
use crate::thread::{ThreadId, ThreadManager};

use super::abi::{
    ABI_OK, ABI_VERSION_1, ERR_ALREADY_TERMINAL, ERR_DOMAIN_MISMATCH, ERR_INTERNAL,
    ERR_INVALID_ARG, ERR_PERM_DENIED, ERR_STALE_COMPLETION, ERR_UNKNOWN_SYSCALL, ERR_WOULD_BLOCK,
    IPC_REQ_FLAG_HAS_CAP, IPC_SEND_FLAG_RETRIEVE_PENDING, MAX_ABI_INLINE_PAYLOAD, SYS_ABI_INFO,
    SYS_DIAG_WRITE, SYS_HANDLE_CLOSE, SYS_IPC_CANCEL, SYS_IPC_POLL_COMPLETION, SYS_IPC_RECV,
    SYS_IPC_SEND, SYS_IPC_WAIT, SYS_PROC_EXIT, SYS_THREAD_EXIT, UserAbiInfo, UserCompletionToken,
    UserIpcRecvRes, UserIpcSendReq, validate_completion_token, validate_ipc_send_req,
};
use super::completion::{
    DomainRecvRecoveryTable, UserCompletionTable, close_reclaimed_handles, map_ipc_err,
};
use super::{
    IPC_RECV_FLAG_RETRY_PENDING, IPC_RIGHT_READ, IPC_RIGHT_WRITE, bytes_as_struct,
    decode_ipc_send_msg, decode_wait_condition, encode_ipc_recv_res, exec_diag_write,
    exec_ipc_cancel, exec_ipc_poll_completion, struct_as_bytes, unpack_cap_token,
    unpack_handle_token, with_endpoint_auth,
};

/// Kernel subsystems required to execute production ABI `v1` syscalls.
pub struct SyscallManagers<'a> {
    pub domains: &'a DomainManager,
    pub revocation: &'a RevocationAuthority,
    pub coord: &'a TransferCoordinator,
    pub ipc: &'a IpcManager,
    pub completions: &'a UserCompletionTable,
    pub recv_recovery: &'a DomainRecvRecoveryTable,
    pub procs: &'a ProcessManager,
    pub threads: &'a ThreadManager,
    pub sched: &'a Scheduler,
    pub wait_queues: &'a [&'a WaitQueue],
    pub diag_sink: &'a mut dyn FnMut(&[u8]),
}

/// Identity of the currently executing User Thread invoking a syscall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyscallCaller {
    pub domain: ManagedDomainId,
    pub thread: ThreadId,
    pub process: ProcessId,
    /// Optional peer Domain for `send_with_transfer` when the endpoint binds a peer.
    pub peer_domain: Option<ManagedDomainId>,
}

/// Lifecycle action requested by the syscall after updating `frame.rax`/`frame.rdx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallFlow {
    Continue,
    ThreadExit(i32),
    ProcessExit(i32),
    BlockSwitch { plan: SwitchPlan },
}

/// Raw syscall outcome `(return_value, error_code, flow)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyscallOutcome {
    pub value: u64,
    pub err: u64,
    pub flow: SyscallFlow,
}

impl SyscallOutcome {
    pub const fn ok(value: u64) -> Self {
        Self {
            value,
            err: ABI_OK,
            flow: SyscallFlow::Continue,
        }
    }

    pub const fn err(err: u64) -> Self {
        Self {
            value: 0,
            err,
            flow: SyscallFlow::Continue,
        }
    }
}

/// High-level exception disposition separating recoverable UserCopy `#PF`,
/// ordinary Ring 3 User faults, and fatal Kernel exceptions (`WP-10-DESIGN.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionDisposition {
    RecoverUserCopy,
    TerminateUser { vector: u64, error_code: u64 },
    FatalKernel,
}

/// Authoritative Process/Domain/IPC/Completion/RecvRecovery/Thread teardown helper
/// shared by `SYS_PROC_EXIT` and exception-driven `TerminateUser` (`D5`).
pub fn terminate_user_process(
    caller: &SyscallCaller,
    mgrs: &mut SyscallManagers<'_>,
    exit_code: i32,
) {
    let _ = mgrs
        .completions
        .with_table(|t| t.begin_domain_teardown(caller.domain));
    let (handles, n) = mgrs
        .recv_recovery
        .begin_drain_and_take_handles(caller.domain)
        .unwrap_or(([None; super::completion::MAX_PENDING_RECV_DELIVERIES], 0));
    close_reclaimed_handles(mgrs.domains, mgrs.revocation, caller.domain, &handles[..n]);
    let _ = mgrs
        .completions
        .retry_pending_consumes(mgrs.ipc, Some(caller.domain));
    let _ = mgrs.procs.exit_process_with_ipc(
        mgrs.domains,
        mgrs.threads,
        mgrs.sched,
        mgrs.revocation,
        mgrs.wait_queues,
        mgrs.ipc,
        mgrs.coord,
        caller.process,
        exit_code,
    );
}

/// Pure classifier used by `ferrum_exception_dispatch` and host tests.
pub const fn classify_exception_mode(
    cs: u64,
    vector: u64,
    error_code: u64,
    recovered_user_copy: bool,
) -> ExceptionDisposition {
    if recovered_user_copy {
        return ExceptionDisposition::RecoverUserCopy;
    }
    if (cs & 3) == 3 {
        return ExceptionDisposition::TerminateUser { vector, error_code };
    }
    ExceptionDisposition::FatalKernel
}

pub type CopyInFn<'a> = &'a mut dyn FnMut(u64, &mut [u8]) -> Result<(), u64>;
pub type CopyOutFn<'a> = &'a mut dyn FnMut(u64, &[u8]) -> Result<(), u64>;

/// Dispatches all 10 ABI `v1` syscalls (`0..=9`) through real Kernel managers.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_syscall(
    nr: u64,
    args: [u64; 6],
    caller: SyscallCaller,
    mgrs: &mut SyscallManagers<'_>,
    copy_in: CopyInFn<'_>,
    copy_out: CopyOutFn<'_>,
) -> SyscallOutcome {
    let [a0, a1, a2, a3, a4, _a5] = args;
    match nr {
        SYS_ABI_INFO => {
            let info = UserAbiInfo {
                size: 16,
                version: ABI_VERSION_1,
                features: 1,
            };
            match copy_out(a0, struct_as_bytes(&info)) {
                Ok(()) => SyscallOutcome::ok(0),
                Err(e) => SyscallOutcome::err(e),
            }
        }
        SYS_THREAD_EXIT => {
            let code = a0 as i32;
            // Distinct Thread-only exit: leaves the owning Process alive if other Threads remain.
            let _ = mgrs.threads.request_exit(caller.thread, code);
            let _ = mgrs.threads.finish_exit(caller.thread);
            SyscallOutcome {
                value: 0,
                err: ABI_OK,
                flow: SyscallFlow::ThreadExit(code),
            }
        }
        SYS_PROC_EXIT => {
            let code = a0 as i32;
            terminate_user_process(&caller, mgrs, code);
            SyscallOutcome {
                value: 0,
                err: ABI_OK,
                flow: SyscallFlow::ProcessExit(code),
            }
        }
        SYS_HANDLE_CLOSE => {
            let handle = match unpack_handle_token(caller.domain, a0) {
                Ok(h) => h,
                Err(e) => return SyscallOutcome::err(e),
            };
            let auth = match mgrs.domains.authority(caller.domain) {
                Ok(a) => a,
                Err(_) => return SyscallOutcome::err(ERR_INTERNAL),
            };
            match auth.close_handle(mgrs.revocation, handle, None) {
                Ok(_) => SyscallOutcome::ok(0),
                Err(crate::cap::CapError::WrongDomain) => SyscallOutcome::err(ERR_DOMAIN_MISMATCH),
                Err(_) => SyscallOutcome::err(ERR_PERM_DENIED),
            }
        }
        SYS_DIAG_WRITE => {
            let len = a3 as usize;
            if len == 0 || len > MAX_ABI_INLINE_PAYLOAD {
                return SyscallOutcome::err(ERR_INVALID_ARG);
            }
            let mut staged = [0u8; MAX_ABI_INLINE_PAYLOAD];
            if let Err(e) = copy_in(a2, &mut staged[..len]) {
                return SyscallOutcome::err(e);
            }
            match exec_diag_write(
                mgrs.domains,
                mgrs.revocation,
                caller.domain,
                a0,
                a1,
                &staged[..len],
                &mut *mgrs.diag_sink,
            ) {
                Ok(n) => SyscallOutcome::ok(n as u64),
                Err(e) => SyscallOutcome::err(e),
            }
        }
        SYS_IPC_SEND => exec_sys_ipc_send(a0, a1, a2, a3, a4, caller, mgrs, copy_in, copy_out),
        SYS_IPC_RECV => exec_sys_ipc_recv(a0, a1, a2, a3, caller, mgrs, copy_out),
        SYS_IPC_POLL_COMPLETION => {
            let mut raw = [0u8; core::mem::size_of::<UserCompletionToken>()];
            if let Err(e) = copy_in(a0, &mut raw) {
                return SyscallOutcome::err(e);
            }
            let tok: UserCompletionToken = match bytes_as_struct(&raw) {
                Ok(t) => t,
                Err(e) => return SyscallOutcome::err(e),
            };
            if let Err(e) = validate_completion_token(&tok) {
                return SyscallOutcome::err(e);
            }
            match exec_ipc_poll_completion(
                mgrs.completions,
                mgrs.ipc,
                caller.domain,
                &tok,
                a2,
                |out| copy_out(a1, struct_as_bytes(out)),
            ) {
                Ok(v) => SyscallOutcome::ok(v),
                Err(e) => SyscallOutcome::err(e),
            }
        }
        SYS_IPC_WAIT => exec_sys_ipc_wait(a0, a1, a2, a3, a4, caller, mgrs, copy_in),
        SYS_IPC_CANCEL => {
            let mut raw = [0u8; core::mem::size_of::<UserCompletionToken>()];
            if let Err(e) = copy_in(a0, &mut raw) {
                return SyscallOutcome::err(e);
            }
            let tok: UserCompletionToken = match bytes_as_struct(&raw) {
                Ok(t) => t,
                Err(e) => return SyscallOutcome::err(e),
            };
            if let Err(e) = validate_completion_token(&tok) {
                return SyscallOutcome::err(e);
            }
            match exec_ipc_cancel(
                mgrs.completions,
                mgrs.domains,
                mgrs.coord,
                mgrs.revocation,
                mgrs.ipc,
                mgrs.threads,
                mgrs.sched,
                caller.domain,
                &tok,
            ) {
                Ok(()) => SyscallOutcome::ok(0),
                Err(e) => SyscallOutcome::err(e),
            }
        }
        _ => SyscallOutcome::err(ERR_UNKNOWN_SYSCALL),
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sys_ipc_send(
    ep_handle: u64,
    ep_cap: u64,
    req_ptr: u64,
    out_tok_ptr: u64,
    flags: u64,
    caller: SyscallCaller,
    mgrs: &mut SyscallManagers<'_>,
    copy_in: CopyInFn<'_>,
    copy_out: CopyOutFn<'_>,
) -> SyscallOutcome {
    if (flags & !IPC_SEND_FLAG_RETRIEVE_PENDING) != 0 {
        return SyscallOutcome::err(ERR_INVALID_ARG);
    }

    // Recovery mode: retrieve a committed token whose initial copy-out faulted.
    if (flags & IPC_SEND_FLAG_RETRIEVE_PENDING) != 0 {
        let request_cookie = req_ptr;
        let (lease, pub_tok) = match mgrs
            .completions
            .with_table(|t| t.claim_pending_send(caller.domain, request_cookie))
        {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) | Err(e) => return SyscallOutcome::err(e),
        };
        let copy_res = copy_out(out_tok_ptr, struct_as_bytes(&pub_tok));
        let _ = mgrs
            .completions
            .with_table(|t| t.finish_send_copy_out(lease, copy_res.is_ok()));
        return match copy_res {
            Ok(()) => SyscallOutcome::ok(0),
            Err(e) => SyscallOutcome::err(e),
        };
    }

    let mut raw = [0u8; core::mem::size_of::<UserIpcSendReq>()];
    if let Err(e) = copy_in(req_ptr, &mut raw) {
        return SyscallOutcome::err(e);
    }
    let req: UserIpcSendReq = match bytes_as_struct(&raw) {
        Ok(r) => r,
        Err(e) => return SyscallOutcome::err(e),
    };
    if let Err(e) = validate_ipc_send_req(&req) {
        return SyscallOutcome::err(e);
    }

    // Reserve completion slot BEFORE calling IPC so a committed send can never be lost.
    let mut lease = match mgrs
        .completions
        .with_table(|t| t.reserve_send(caller.domain, req.request_cookie))
    {
        Ok(Ok(l)) => l,
        Ok(Err(e)) | Err(e) => return SyscallOutcome::err(e),
    };

    let has_cap = (req.flags & IPC_REQ_FLAG_HAS_CAP) != 0;
    let send_res = with_endpoint_auth(
        mgrs.domains,
        mgrs.revocation,
        caller.domain,
        ep_handle,
        ep_cap,
        IPC_RIGHT_WRITE,
        |auth, _ep_id| {
            if !has_cap {
                let (msg, deadline, _mode) = decode_ipc_send_msg(&req, None)?;
                mgrs.ipc
                    .send_async(
                        mgrs.domains,
                        mgrs.revocation,
                        auth,
                        caller.thread,
                        msg,
                        deadline,
                    )
                    .map_err(map_ipc_err)
            } else {
                let rx_dom = caller.peer_domain.ok_or(ERR_INVALID_ARG)?;
                let src_h = unpack_handle_token(caller.domain, req.cap_handle)?;
                let src_c = unpack_cap_token(caller.domain, req.cap_token)?;
                let src_lease = mgrs
                    .domains
                    .lookup_lease(caller.domain, src_h)
                    .map_err(|_| ERR_PERM_DENIED)?;
                let out = (|| {
                    if (src_c.slot_idx as usize) >= crate::cap::MAX_CAPS_PER_DOMAIN {
                        return Err(ERR_PERM_DENIED);
                    }
                    let derive_spec = if req.transfer_mode == 2 {
                        let (rights, scope) = mgrs
                            .domains
                            .authority(caller.domain)
                            .map_err(|_| ERR_INTERNAL)?
                            .with_inner(|inner| {
                                let c_slot = inner.caps.slot_ref(src_c.slot_idx as usize);
                                if c_slot.generation != src_c.generation {
                                    return Err(ERR_PERM_DENIED);
                                }
                                Ok((c_slot.rights, CapScope::Full))
                            })
                            .map_err(|_| ERR_INTERNAL)??;
                        Some((rights, scope))
                    } else {
                        None
                    };
                    let (msg, deadline, mode_opt) = decode_ipc_send_msg(&req, derive_spec)?;
                    let mode = mode_opt.unwrap_or(TransferMode::Move);
                    mgrs.ipc
                        .send_with_transfer(
                            mgrs.domains,
                            mgrs.revocation,
                            mgrs.coord,
                            auth,
                            caller.thread,
                            rx_dom,
                            src_h,
                            src_c,
                            &src_lease,
                            mode,
                            msg,
                            deadline,
                        )
                        .map_err(map_ipc_err)
                })();
                let _ = mgrs
                    .domains
                    .release_lease(mgrs.revocation, caller.domain, src_lease);
                out
            }
        },
    );

    let internal_tok = match send_res {
        Ok(tok) => tok,
        Err(e) => {
            let _ = mgrs
                .completions
                .with_table(|t| t.abort_send_reservation(lease));
            return SyscallOutcome::err(e);
        }
    };

    if let Err(e) = mgrs
        .completions
        .with_table(|t| t.bind_completion(&mut lease, internal_tok))
        .unwrap_or(Err(ERR_INTERNAL))
    {
        return SyscallOutcome::err(e);
    }

    let pub_tok = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: lease.token_lo,
        token_hi: lease.token_hi,
    };
    let copy_res = copy_out(out_tok_ptr, struct_as_bytes(&pub_tok));
    let _ = mgrs
        .completions
        .with_table(|t| t.finish_send_copy_out(lease, copy_res.is_ok()));
    match copy_res {
        Ok(()) => SyscallOutcome::ok(0),
        Err(e) => SyscallOutcome::err(e),
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sys_ipc_recv(
    ep_handle: u64,
    ep_cap: u64,
    out_res_ptr: u64,
    flags: u64,
    caller: SyscallCaller,
    mgrs: &mut SyscallManagers<'_>,
    copy_out: CopyOutFn<'_>,
) -> SyscallOutcome {
    if (flags & !IPC_RECV_FLAG_RETRY_PENDING) != 0 {
        return SyscallOutcome::err(ERR_INVALID_ARG);
    }

    // Same-Domain cross-Thread recovery path (strict FIFO by lowest accepted_seq).
    if (flags & IPC_RECV_FLAG_RETRY_PENDING) != 0 {
        let ep_res = with_endpoint_auth(
            mgrs.domains,
            mgrs.revocation,
            caller.domain,
            ep_handle,
            ep_cap,
            IPC_RIGHT_READ,
            |_auth, ep_id| Ok(ep_id),
        );
        let ep_id = match ep_res {
            Ok(id) => id,
            Err(e) => return SyscallOutcome::err(e),
        };
        let (lease, delivered) = match mgrs.recv_recovery.claim_next_ready(caller.domain, ep_id) {
            Ok(Some(pair)) => pair,
            Ok(None) => return SyscallOutcome::err(ERR_STALE_COMPLETION),
            Err(e) => return SyscallOutcome::err(e),
        };
        if let Err(e) = mgrs
            .ipc
            .wake_recv_completion_waiters(ep_id, mgrs.threads, mgrs.sched)
        {
            match mgrs.recv_recovery.finish_delivery(lease, false) {
                Ok(Some(h)) => {
                    close_reclaimed_handles(
                        mgrs.domains,
                        mgrs.revocation,
                        caller.domain,
                        &[Some(h)],
                    );
                }
                Ok(None) => {}
                Err(fin_err) => return SyscallOutcome::err(fin_err),
            }
            return SyscallOutcome::err(map_ipc_err(e));
        }
        let encoded: UserIpcRecvRes = encode_ipc_recv_res(&delivered);
        let copy_res = copy_out(out_res_ptr, struct_as_bytes(&encoded));
        match mgrs.recv_recovery.finish_delivery(lease, copy_res.is_ok()) {
            Ok(Some(h)) => {
                close_reclaimed_handles(mgrs.domains, mgrs.revocation, caller.domain, &[Some(h)]);
            }
            Ok(None) => {}
            Err(fin_err) => {
                return SyscallOutcome::err(match copy_res {
                    Err(e) => e,
                    Ok(()) => fin_err,
                });
            }
        }
        return match copy_res {
            Ok(()) => SyscallOutcome::ok(1),
            Err(e) => SyscallOutcome::err(e),
        };
    }

    let (lease, recv_res, ep_id) = match with_endpoint_auth(
        mgrs.domains,
        mgrs.revocation,
        caller.domain,
        ep_handle,
        ep_cap,
        IPC_RIGHT_READ,
        |auth, ep_id| {
            let lease = mgrs.recv_recovery.reserve_recv(caller.domain, ep_id)?;
            let r = mgrs
                .ipc
                .receive(mgrs.domains, mgrs.revocation, mgrs.coord, auth)
                .map_err(map_ipc_err);
            Ok((lease, r, ep_id))
        },
    ) {
        Ok(triple) => triple,
        Err(e) => return SyscallOutcome::err(e),
    };

    let delivered = match recv_res {
        Ok(Some(d)) => d,
        Ok(None) => {
            mgrs.recv_recovery.abort_recv_reservation(lease);
            return SyscallOutcome::err(ERR_WOULD_BLOCK);
        }
        Err(e) => {
            mgrs.recv_recovery.abort_recv_reservation(lease);
            return SyscallOutcome::err(e);
        }
    };

    if let Err(maybe_handle) = mgrs.recv_recovery.publish_for_delivery(lease, delivered) {
        if let Some(h) = maybe_handle {
            close_reclaimed_handles(mgrs.domains, mgrs.revocation, caller.domain, &[Some(h)]);
        }
        mgrs.recv_recovery.abort_recv_reservation(lease);
        return SyscallOutcome::err(ERR_INTERNAL);
    }

    // Wake Scheduler-bound Completion/Writable waiters AFTER persisting the received
    // message in `recv_recovery`. If wakeup fails, leave the delivery in `Ready` state
    // for `IPC_RECV_FLAG_RETRY_PENDING` and report the wakeup error explicitly.
    if let Err(e) = mgrs
        .ipc
        .wake_recv_completion_waiters(ep_id, mgrs.threads, mgrs.sched)
    {
        match mgrs.recv_recovery.finish_delivery(lease, false) {
            Ok(Some(h)) => {
                close_reclaimed_handles(mgrs.domains, mgrs.revocation, caller.domain, &[Some(h)]);
            }
            Ok(None) => {}
            Err(fin_err) => return SyscallOutcome::err(fin_err),
        }
        return SyscallOutcome::err(map_ipc_err(e));
    }

    let encoded: UserIpcRecvRes = encode_ipc_recv_res(&delivered);
    let copy_res = copy_out(out_res_ptr, struct_as_bytes(&encoded));
    match mgrs.recv_recovery.finish_delivery(lease, copy_res.is_ok()) {
        Ok(Some(h)) => {
            close_reclaimed_handles(mgrs.domains, mgrs.revocation, caller.domain, &[Some(h)]);
        }
        Ok(None) => {}
        Err(fin_err) => {
            return SyscallOutcome::err(match copy_res {
                Err(e) => e,
                Ok(()) => fin_err,
            });
        }
    }
    match copy_res {
        Ok(()) => SyscallOutcome::ok(1),
        Err(e) => SyscallOutcome::err(e),
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sys_ipc_wait(
    ep_handle: u64,
    ep_cap: u64,
    cond_raw: u64,
    cookie_or_tok: u64,
    deadline_ns: u64,
    caller: SyscallCaller,
    mgrs: &mut SyscallManagers<'_>,
    copy_in: CopyInFn<'_>,
) -> SyscallOutcome {
    let cond = match decode_wait_condition(cond_raw) {
        Ok(c) => c,
        Err(e) => return SyscallOutcome::err(e),
    };
    let deadline = if deadline_ns == 0 {
        None
    } else {
        Some(deadline_ns)
    };

    // For `Completion` waits, validate the sender-owned `UserCompletionToken`
    // and derive the channel wait cookie without exposing internal tokens.
    let (req_rights, wait_cookie) = if matches!(cond, crate::ipc::IpcWaitCondition::Completion) {
        let mut raw = [0u8; core::mem::size_of::<UserCompletionToken>()];
        if let Err(e) = copy_in(cookie_or_tok, &mut raw) {
            return SyscallOutcome::err(e);
        }
        let tok: UserCompletionToken = match bytes_as_struct(&raw) {
            Ok(t) => t,
            Err(e) => return SyscallOutcome::err(e),
        };
        if let Err(e) = validate_completion_token(&tok) {
            return SyscallOutcome::err(e);
        }
        let lease = match mgrs
            .completions
            .with_table(|t| t.resolve_and_lease(caller.domain, &tok))
        {
            Ok(Ok(l)) => l,
            Ok(Err(e)) | Err(e) => return SyscallOutcome::err(e),
        };
        let Some(internal) = lease.internal_token else {
            let rel_res = mgrs.completions.release_op_lease_or_defer(lease);
            return match super::finish_with_lease_release(Err(ERR_STALE_COMPLETION), rel_res) {
                Ok(v) => SyscallOutcome::ok(v),
                Err(e) => SyscallOutcome::err(e),
            };
        };
        // Fast-path: if the completion is already terminal, avoid blocking.
        let polled = mgrs.ipc.poll_completion(internal);
        let rel_res = mgrs.completions.release_op_lease_or_defer(lease);
        match polled {
            Ok(Some(_)) => {
                if let Err(e) = rel_res {
                    return SyscallOutcome::err(e);
                }
                return SyscallOutcome::ok(1);
            }
            Ok(None) => {
                if let Err(e) = rel_res {
                    return SyscallOutcome::err(e);
                }
            }
            Err(e) => return SyscallOutcome::err(map_ipc_err(e)),
        }
        (IPC_RIGHT_WRITE, tok.token_lo)
    } else {
        let rights = match cond {
            crate::ipc::IpcWaitCondition::Readable => IPC_RIGHT_READ,
            _ => IPC_RIGHT_WRITE,
        };
        (rights, cookie_or_tok)
    };

    let res = with_endpoint_auth(
        mgrs.domains,
        mgrs.revocation,
        caller.domain,
        ep_handle,
        ep_cap,
        req_rights,
        |_auth, ep_id| {
            mgrs.ipc
                .register_waiter(mgrs.threads, mgrs.sched, ep_id, cond, wait_cookie, deadline)
                .map_err(map_ipc_err)
        },
    );
    match res {
        Ok(IpcWaitResult::ConditionReady)
        | Ok(IpcWaitResult::AlreadyWoken(crate::sync::WaitOutcome::Woken)) => SyscallOutcome::ok(1),
        Ok(IpcWaitResult::AlreadyWoken(crate::sync::WaitOutcome::TimedOut)) => {
            SyscallOutcome::err(ERR_WOULD_BLOCK)
        }
        Ok(IpcWaitResult::AlreadyWoken(crate::sync::WaitOutcome::Cancelled)) => {
            SyscallOutcome::err(ERR_ALREADY_TERMINAL)
        }
        Ok(IpcWaitResult::Blocked { plan, .. }) => SyscallOutcome {
            value: 0,
            err: ABI_OK,
            flow: SyscallFlow::BlockSwitch { plan },
        },
        Err(e) => SyscallOutcome::err(e),
    }
}
