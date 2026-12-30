// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-11 `SYS_DIAG_WRITE` capability matrix and IPC exhaustion/peer-loss tests
//! (relocated from `diag::service_proto` so `diag` tests cover protocol codec only).

use core::cell::RefCell;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::cap::{
    CapScope, RIGHT_USE, RIGHT_WRITE, ResourceIdentity, ResourceKind, ResourceRights,
    RevocationAuthority, TransferCoordinator,
};
use crate::domain::{DomainKind, DomainManager};
use crate::ipc::{EndpointAuth, IpcManager, IpcMessage};
use crate::proc::ProcessManager;
use crate::sched::Scheduler;
use crate::syscall::{
    ABI_OK, ABI_VERSION_1, CompletionEntryState, DomainRecvRecoveryTable, ERR_CAPACITY_EXCEEDED,
    ERR_INTERNAL, ERR_PERM_DENIED, ERR_USER_COPY_FAULT, IPC_POLL_FLAG_CONSUME,
    IPC_SEND_FLAG_RETRIEVE_PENDING, MAX_ABI_INLINE_PAYLOAD, MAX_PENDING_RECV_DELIVERIES,
    MAX_USER_COMPLETION_ENTRIES, SYS_DIAG_WRITE, SYS_IPC_POLL_COMPLETION, SYS_IPC_SEND,
    SyscallCaller, SyscallManagers, UserCompletionOutcome, UserCompletionTable,
    UserCompletionToken, UserIpcSendReq, bytes_as_struct, diagnostic_sink_identity,
    dispatch_syscall, pack_cap_token, pack_handle_token, struct_as_bytes,
};
use crate::thread::{ProcessRef, ThreadManager, ThreadPriority};

#[test]
fn wp11_diag_write_capability_positive_and_negative_matrix() {
    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let svc_dom = domains.create_domain(DomainKind::User, None).unwrap();
    let svc_proc = procs.begin_create(0x1100).unwrap();
    procs.initialize_process(svc_proc).unwrap();
    procs.attach_domain(&domains, svc_proc, svc_dom).unwrap();
    let svc_thread = threads
        .allocate_thread(
            &domains,
            svc_dom,
            Some(ProcessRef {
                slot_idx: svc_proc.slot_idx(),
                generation: svc_proc.generation(),
            }),
            ThreadPriority::Normal,
        )
        .unwrap();
    let caller = SyscallCaller {
        domain: svc_dom,
        thread: svc_thread,
        process: svc_proc,
        peer_domain: None,
    };

    // 1. Valid Handle + valid Capability (USE | WRITE, Full scope).
    let full_rights =
        ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE).unwrap();
    let (h_ok, c_ok) = domains
        .grant_root(
            &revocation,
            svc_dom,
            diagnostic_sink_identity(),
            full_rights,
            CapScope::Full,
        )
        .unwrap();

    // 2. Valid Handle with insufficient rights (USE only, no WRITE).
    let use_only = ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE).unwrap();
    let (h_ro, c_ro) = domains
        .grant_root(
            &revocation,
            svc_dom,
            diagnostic_sink_identity(),
            use_only,
            CapScope::Full,
        )
        .unwrap();

    // 3. Valid Handle with wrong resource identity / scope.
    let wrong_id = ResourceIdentity::new(ResourceKind::DiagnosticSink, 999, 1);
    let (h_wrong_id, c_wrong_id) = domains
        .grant_root(&revocation, svc_dom, wrong_id, full_rights, CapScope::Full)
        .unwrap();

    // 3b. Valid Handle + valid Capability with narrower/wrong scope (`Range` vs `Full`).
    let (h_narrow, c_narrow) = domains
        .grant_root(
            &revocation,
            svc_dom,
            diagnostic_sink_identity(),
            full_rights,
            CapScope::Range { offset: 0, len: 16 },
        )
        .unwrap();

    // 4. Revoked Capability.
    let (h_rev, c_rev) = domains
        .grant_root(
            &revocation,
            svc_dom,
            diagnostic_sink_identity(),
            full_rights,
            CapScope::Full,
        )
        .unwrap();
    domains
        .authority(svc_dom)
        .unwrap()
        .revoke_handle(&revocation, h_rev, c_rev)
        .unwrap();

    let sink_calls = AtomicUsize::new(0);
    let last_msg = RefCell::new(([0u8; 32], 0usize));
    let mut diag_sink = |msg: &[u8]| {
        sink_calls.fetch_add(1, Ordering::Relaxed);
        let mut slot = last_msg.borrow_mut();
        let n = msg.len().min(slot.0.len());
        slot.0[..n].copy_from_slice(&msg[..n]);
        slot.1 = n;
    };
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &revocation,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched,
        wait_queues: &[],
        diag_sink: &mut diag_sink,
    };
    let msg = b"wp11-ok";
    let mut copy_in = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
        dst.copy_from_slice(&msg[..dst.len()]);
        Ok(())
    };
    let mut copy_out = |_dst: u64, _src: &[u8]| -> Result<(), u64> { Ok(()) };

    // Positive path: valid Handle + valid Capability.
    let out_ok = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_ok),
            pack_cap_token(c_ok),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_ok.err, ABI_OK);
    assert_eq!(out_ok.value, msg.len() as u64);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);
    assert_eq!(&last_msg.borrow().0[..last_msg.borrow().1], msg);

    // Negative: valid Handle, missing Capability (0) rejected before sensitive effect.
    let out_nocap = dispatch_syscall(
        SYS_DIAG_WRITE,
        [pack_handle_token(h_ok), 0, 0x1000, msg.len() as u64, 0, 0],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_ne!(out_nocap.err, ABI_OK);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: valid Handle, forged non-zero Capability token denied by Kernel.
    let out_forged = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_ok),
            pack_cap_token(c_ok) ^ 1,
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_forged.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: insufficient rights (USE without WRITE).
    let out_ro = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_ro),
            pack_cap_token(c_ro),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_ro.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: wrong resource identity.
    let out_wrong = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_wrong_id),
            pack_cap_token(c_wrong_id),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_wrong.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: wrong scope (narrower `Range` cannot satisfy `CapScope::Full`).
    let out_scope = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_narrow),
            pack_cap_token(c_narrow),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_scope.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: revoked Capability.
    let out_rev = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_rev),
            pack_cap_token(c_rev),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_rev.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);

    // Negative: stale/closed Handle.
    domains
        .authority(svc_dom)
        .unwrap()
        .close_handle(&revocation, h_ok, None)
        .unwrap();
    let out_stale = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(h_ok),
            pack_cap_token(c_ok),
            0x1000,
            msg.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(out_stale.err, ERR_PERM_DENIED);
    assert_eq!(sink_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn wp11_ipc_queue_exhaustion_peer_loss_and_committed_effect() {
    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let svc_dom = domains.create_domain(DomainKind::User, None).unwrap();
    let peer_dom = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let svc_proc = procs.begin_create(0x1101).unwrap();
    procs.initialize_process(svc_proc).unwrap();
    procs.attach_domain(&domains, svc_proc, svc_dom).unwrap();
    let svc_thread = threads
        .allocate_thread(
            &domains,
            svc_dom,
            Some(ProcessRef {
                slot_idx: svc_proc.slot_idx(),
                generation: svc_proc.generation(),
            }),
            ThreadPriority::Normal,
        )
        .unwrap();
    let peer_thread = threads
        .allocate_thread(&domains, peer_dom, None, ThreadPriority::Normal)
        .unwrap();

    let pair = ipc
        .create_channel_pair(&domains, &revocation, svc_dom, peer_dom)
        .unwrap();
    let diag_rights =
        ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE).unwrap();
    let (diag_h, diag_c) = domains
        .grant_root(
            &revocation,
            svc_dom,
            diagnostic_sink_identity(),
            diag_rights,
            CapScope::Full,
        )
        .unwrap();

    let caller = SyscallCaller {
        domain: svc_dom,
        thread: svc_thread,
        process: svc_proc,
        peer_domain: Some(peer_dom),
    };
    let sink_commits = AtomicUsize::new(0);
    let mut diag_sink = |_msg: &[u8]| {
        sink_commits.fetch_add(1, Ordering::Relaxed);
    };
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &revocation,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched,
        wait_queues: &[],
        diag_sink: &mut diag_sink,
    };

    // 1. Committed diagnostic effect followed by response copy-out failure:
    //    the committed diagnostic effect remains recorded (NOT rolled back).
    let diag_payload = b"committed-effect";
    let mut copy_in_diag = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
        dst.copy_from_slice(&diag_payload[..dst.len()]);
        Ok(())
    };
    let mut copy_out_ok = |_dst: u64, _src: &[u8]| -> Result<(), u64> { Ok(()) };
    let diag_out = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(diag_h),
            pack_cap_token(diag_c),
            0x2000,
            diag_payload.len() as u64,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in_diag,
        &mut copy_out_ok,
    );
    assert_eq!(diag_out.err, ABI_OK);
    assert_eq!(sink_commits.load(Ordering::Relaxed), 1);

    let send_req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 4,
        msg_tag: 1,
        request_cookie: 0xAA01,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    let send_bytes = struct_as_bytes(&send_req);
    let mut copy_in_send = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
        dst.copy_from_slice(&send_bytes[..dst.len()]);
        Ok(())
    };
    let mut copy_out_fail =
        |_dst: u64, _src: &[u8]| -> Result<(), u64> { Err(ERR_USER_COPY_FAULT) };
    let send_fault = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x3000,
            0x4000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in_send,
        &mut copy_out_fail,
    );
    assert_eq!(send_fault.err, ERR_USER_COPY_FAULT);
    // The earlier committed diagnostic side effect is NEVER rolled back.
    assert_eq!(sink_commits.load(Ordering::Relaxed), 1);

    // 2. Retain EVERY issued completion token (including the copy-out-failed send `0xAA01`
    //    retrieved via `IPC_SEND_FLAG_RETRIEVE_PENDING`, `0xAA02`, and every successful send
    //    during queue exhaustion) in bounded test storage.
    let mut issued_tokens: [Option<UserCompletionToken>; 34] = [None; 34];
    let mut issued_count = 0usize;

    let mut tok_bytes = [0u8; core::mem::size_of::<UserCompletionToken>()];
    let mut co_retrieve = |_dst: u64, src: &[u8]| -> Result<(), u64> {
        tok_bytes[..src.len()].copy_from_slice(src);
        Ok(())
    };
    let retrieve_0 = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0xAA01,
            0x4000,
            IPC_SEND_FLAG_RETRIEVE_PENDING,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in_send,
        &mut co_retrieve,
    );
    assert_eq!(retrieve_0.err, ABI_OK);
    issued_tokens[issued_count] = Some(bytes_as_struct(&tok_bytes).unwrap());
    issued_count += 1;

    let mut pending_req = send_req;
    pending_req.request_cookie = 0xAA02;
    let pending_bytes = struct_as_bytes(&pending_req);
    let mut copy_in_pending = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
        dst.copy_from_slice(&pending_bytes[..dst.len()]);
        Ok(())
    };
    let mut co_first = |_dst: u64, src: &[u8]| -> Result<(), u64> {
        tok_bytes[..src.len()].copy_from_slice(src);
        Ok(())
    };
    let first_send = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x3000,
            0x4000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in_pending,
        &mut co_first,
    );
    assert_eq!(first_send.err, ABI_OK);
    issued_tokens[issued_count] = Some(bytes_as_struct(&tok_bytes).unwrap());
    issued_count += 1;

    let mut last_err = ABI_OK;
    for i in 0..32u64 {
        let mut req = send_req;
        req.request_cookie = 0xBB00 + i;
        let bytes = struct_as_bytes(&req);
        let mut ci = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
            dst.copy_from_slice(&bytes[..dst.len()]);
            Ok(())
        };
        let mut co = |_dst: u64, src: &[u8]| -> Result<(), u64> {
            tok_bytes[..src.len()].copy_from_slice(src);
            Ok(())
        };
        let out = dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x3000,
                0x4000,
                0,
                0,
            ],
            caller,
            &mut mgrs,
            &mut ci,
            &mut co,
        );
        if out.err != ABI_OK {
            last_err = out.err;
            break;
        }
        issued_tokens[issued_count] = Some(bytes_as_struct(&tok_bytes).unwrap());
        issued_count += 1;
    }
    assert!(issued_count >= 2);
    assert!(
        matches!(
            last_err,
            ERR_CAPACITY_EXCEEDED | crate::syscall::ERR_WOULD_BLOCK
        ),
        "expected queue exhaustion error, got {last_err}"
    );

    // 3. Peer loss: close peer endpoint `ep_b`, consume EVERY issued completion token
    //    through the real `SYS_IPC_POLL_COMPLETION` path asserting `PeerLost` (4),
    //    reject new sends, and verify zero stranded entries or leases.
    let peer_lease = domains.lookup_lease(peer_dom, pair.handle_b).unwrap();
    let peer_auth = EndpointAuth {
        domain: peer_dom,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &peer_lease,
    };
    ipc.send_async(
        &domains,
        &revocation,
        &peer_auth,
        peer_thread,
        IpcMessage::from_slice(1, 0, 99, b"bye").unwrap(),
        None,
    )
    .unwrap();
    domains
        .release_lease(&revocation, peer_dom, peer_lease)
        .unwrap();
    ipc.close_endpoint(Some(&domains), Some(&coord), Some(&revocation), pair.ep_b)
        .unwrap();

    for tok in issued_tokens.iter().take(issued_count) {
        let tok = tok.unwrap();
        let tok_raw = struct_as_bytes(&tok);
        let mut copy_in_tok = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
            dst.copy_from_slice(&tok_raw[..dst.len()]);
            Ok(())
        };
        let mut outcome_bytes = [0u8; core::mem::size_of::<UserCompletionOutcome>()];
        let mut copy_out_outcome = |_dst: u64, src: &[u8]| -> Result<(), u64> {
            outcome_bytes[..src.len()].copy_from_slice(src);
            Ok(())
        };
        let poll_out = dispatch_syscall(
            SYS_IPC_POLL_COMPLETION,
            [0x6000, 0x7000, IPC_POLL_FLAG_CONSUME, 0, 0, 0],
            caller,
            &mut mgrs,
            &mut copy_in_tok,
            &mut copy_out_outcome,
        );
        assert_eq!(poll_out.err, ABI_OK);
        assert_eq!(poll_out.value, 1);
        let outcome: UserCompletionOutcome = bytes_as_struct(&outcome_bytes).unwrap();
        assert_eq!(outcome.outcome_code, 4, "expected PeerLost outcome_code=4");
    }

    // New send on the closed endpoint must fail with `ERR_INTERNAL` (`EndpointClosed`).
    let mut closed_req = send_req;
    closed_req.request_cookie = 0xCC99;
    let closed_bytes = struct_as_bytes(&closed_req);
    let mut ci_closed = |_src: u64, dst: &mut [u8]| -> Result<(), u64> {
        dst.copy_from_slice(&closed_bytes[..dst.len()]);
        Ok(())
    };
    let mut copy_out_noop = |_dst: u64, _src: &[u8]| -> Result<(), u64> { Ok(()) };
    let closed_send = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x3000,
            0x4000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut ci_closed,
        &mut copy_out_noop,
    );
    assert_eq!(closed_send.err, ERR_INTERNAL);

    // Drain/verify zero stranded active leases in completion and receive-recovery tables.
    let (reclaimed, count) = recv_recovery.begin_drain_and_take_handles(svc_dom).unwrap();
    assert_eq!(count, 0);
    for h in &reclaimed {
        assert!(h.is_none());
    }
    for i in 0..MAX_PENDING_RECV_DELIVERIES {
        assert_eq!(
            recv_recovery.slot_active_lease_for_test(svc_dom, i),
            Some(false)
        );
    }
    let remaining = completions
        .with_table(|t| {
            let rem = t.begin_domain_teardown(svc_dom);
            for idx in 0..MAX_USER_COMPLETION_ENTRIES {
                assert_eq!(t.entry_state_for_test(idx), CompletionEntryState::Empty);
                assert_eq!(t.active_ops_for_test(idx), 0);
                assert!(!t.consume_retry_pending_for_test(idx));
            }
            rem
        })
        .unwrap();
    assert_eq!(remaining, 0);
    ipc.close_endpoint(Some(&domains), Some(&coord), Some(&revocation), pair.ep_a)
        .unwrap();
}
