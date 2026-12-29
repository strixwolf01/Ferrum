// SPDX-License-Identifier: GPL-2.0-or-later

//! Kernel-side codec for the bounded, versioned WP-11 diagnostic IPC protocol (`v1`).
//!
//! Independently defined from `ferrum-rt` to preserve `ABI-001` separation; wire layout
//! is pinned by compile-time `size_of`/`align_of`/`offset_of` assertions.

use crate::syscall::MAX_ABI_INLINE_PAYLOAD;

pub const DIAG_PROTO_MAGIC: u32 = 0x4644_4947; // "FDIG"
pub const DIAG_PROTO_VERSION_1: u16 = 1;

pub const DIAG_MSG_KIND_REQUEST: u16 = 1;
pub const DIAG_MSG_KIND_RESPONSE: u16 = 2;

pub const DIAG_OP_PING: u16 = 1;
pub const DIAG_OP_WRITE: u16 = 2;
pub const DIAG_OP_PROBE_DENIED: u16 = 3;
pub const DIAG_OP_SHUTDOWN: u16 = 4;

pub const DIAG_REQ_FLAG_NONE: u16 = 0;
/// Exercises the Kernel authorization denial path using a forged non-zero Capability token.
pub const DIAG_REQ_FLAG_USE_FORGED_CAP: u16 = 1 << 0;
pub const DIAG_REQ_SUPPORTED_FLAGS: u16 = DIAG_REQ_FLAG_USE_FORGED_CAP;

pub const DIAG_RESP_FLAG_NONE: u16 = 0;
pub const DIAG_RESP_FLAG_EFFECT_COMMITTED: u16 = 1 << 0;
pub const DIAG_RESP_SUPPORTED_FLAGS: u16 = DIAG_RESP_FLAG_EFFECT_COMMITTED;

pub const DIAG_STATUS_OK: u32 = 0;
pub const DIAG_STATUS_MALFORMED: u32 = 1;
pub const DIAG_STATUS_UNSUPPORTED: u32 = 2;
pub const DIAG_STATUS_DENIED: u32 = 3;
pub const DIAG_STATUS_OP_FAILED: u32 = 4;
pub const DIAG_STATUS_PEER_LOST: u32 = 5;

pub const DIAG_REQ_HEADER_LEN: usize = core::mem::size_of::<DiagRequestHeader>();
pub const DIAG_MAX_REQ_PAYLOAD: usize = MAX_ABI_INLINE_PAYLOAD - DIAG_REQ_HEADER_LEN;
pub const DIAG_RESP_HEADER_LEN: usize = core::mem::size_of::<DiagResponseHeader>();

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagRequestHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub payload_len: u32,
}

const _: () = assert!(core::mem::size_of::<DiagRequestHeader>() == 20);
const _: () = assert!(core::mem::align_of::<DiagRequestHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(DiagRequestHeader, payload_len) == 16);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagResponseHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_kind: u16,
    pub op: u16,
    pub flags: u16,
    pub request_id: u32,
    pub status: u32,
    pub detail_code: u32,
}

const _: () = assert!(core::mem::size_of::<DiagResponseHeader>() == 24);
const _: () = assert!(core::mem::align_of::<DiagResponseHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, version) == 4);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, msg_kind) == 6);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, op) == 8);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, flags) == 10);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, request_id) == 12);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, status) == 16);
const _: () = assert!(core::mem::offset_of!(DiagResponseHeader, detail_code) == 20);

/// Encodes a WP-11 diagnostic service request into `out`.
pub fn encode_diag_request(
    version: u16,
    op: u16,
    flags: u16,
    request_id: u32,
    payload: &[u8],
    out: &mut [u8; MAX_ABI_INLINE_PAYLOAD],
) -> Option<usize> {
    if payload.len() > DIAG_MAX_REQ_PAYLOAD {
        return None;
    }
    let header = DiagRequestHeader {
        magic: DIAG_PROTO_MAGIC,
        version,
        msg_kind: DIAG_MSG_KIND_REQUEST,
        op,
        flags,
        request_id,
        payload_len: payload.len() as u32,
    };
    out[0..4].copy_from_slice(&header.magic.to_le_bytes());
    out[4..6].copy_from_slice(&header.version.to_le_bytes());
    out[6..8].copy_from_slice(&header.msg_kind.to_le_bytes());
    out[8..10].copy_from_slice(&header.op.to_le_bytes());
    out[10..12].copy_from_slice(&header.flags.to_le_bytes());
    out[12..16].copy_from_slice(&header.request_id.to_le_bytes());
    out[16..20].copy_from_slice(&header.payload_len.to_le_bytes());
    if !payload.is_empty() {
        out[DIAG_REQ_HEADER_LEN..DIAG_REQ_HEADER_LEN + payload.len()].copy_from_slice(payload);
    }
    Some(DIAG_REQ_HEADER_LEN + payload.len())
}

pub const fn is_supported_diag_op(op: u16) -> bool {
    matches!(
        op,
        DIAG_OP_PING | DIAG_OP_WRITE | DIAG_OP_PROBE_DENIED | DIAG_OP_SHUTDOWN
    )
}

pub const fn is_supported_diag_status(status: u32) -> bool {
    status <= DIAG_STATUS_PEER_LOST
}

/// Validates and decodes a WP-11 diagnostic service response.
pub fn decode_diag_response(bytes: &[u8]) -> Option<DiagResponseHeader> {
    if bytes.len() != DIAG_RESP_HEADER_LEN {
        return None;
    }
    let h = DiagResponseHeader {
        magic: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        version: u16::from_le_bytes([bytes[4], bytes[5]]),
        msg_kind: u16::from_le_bytes([bytes[6], bytes[7]]),
        op: u16::from_le_bytes([bytes[8], bytes[9]]),
        flags: u16::from_le_bytes([bytes[10], bytes[11]]),
        request_id: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
        status: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        detail_code: u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    };
    if h.magic != DIAG_PROTO_MAGIC
        || h.version != DIAG_PROTO_VERSION_1
        || h.msg_kind != DIAG_MSG_KIND_RESPONSE
        || (h.flags & !DIAG_RESP_SUPPORTED_FLAGS) != 0
        || !is_supported_diag_status(h.status)
    {
        return None;
    }
    let valid_op = is_supported_diag_op(h.op)
        || (h.op == 0 && matches!(h.status, DIAG_STATUS_MALFORMED | DIAG_STATUS_UNSUPPORTED));
    if !valid_op {
        return None;
    }
    Some(h)
}

/// Validates and decodes a response and verifies its operation and request ID match the request.
pub fn decode_diag_response_for_request(
    bytes: &[u8],
    expected_op: u16,
    expected_request_id: u32,
) -> Option<DiagResponseHeader> {
    let h = decode_diag_response(bytes)?;
    if h.op != expected_op || h.request_id != expected_request_id {
        return None;
    }
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::{
        CapScope, RIGHT_USE, RIGHT_WRITE, ResourceIdentity, ResourceKind, ResourceRights,
        RevocationAuthority, TransferCoordinator,
    };
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{EndpointAuth, IpcManager, IpcMessage};
    use crate::loader::{
        LoadError, LoadUserParams, UnresolvedExtent, load_and_spawn_user_process,
        load_and_spawn_user_process_checked,
    };
    use crate::pmm::PmmAllocator;
    use crate::proc::ProcessManager;
    use crate::sched::Scheduler;
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, CompletionEntryState, DomainRecvRecoveryTable,
        ERR_CAPACITY_EXCEEDED, ERR_INTERNAL, ERR_PERM_DENIED, ERR_USER_COPY_FAULT,
        IPC_POLL_FLAG_CONSUME, IPC_SEND_FLAG_RETRIEVE_PENDING, MAX_PENDING_RECV_DELIVERIES,
        MAX_USER_COMPLETION_ENTRIES, SYS_DIAG_WRITE, SYS_IPC_POLL_COMPLETION, SYS_IPC_SEND,
        SyscallCaller, SyscallManagers, UserCompletionOutcome, UserCompletionTable,
        UserCompletionToken, UserIpcSendReq, bytes_as_struct, diagnostic_sink_identity,
        dispatch_syscall, pack_cap_token, pack_handle_token, struct_as_bytes,
    };
    use crate::thread::{KernelStackDescriptor, ProcessRef, ThreadManager, ThreadPriority};
    use crate::vmm::paging::{HardwareTlb, PageTable, PageTableEntry, PhysPageAccessor};
    use crate::vmm::{KernelLayoutInfo, VirtRange, VmmError, VmmManager};
    use core::cell::{Cell, RefCell};
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wp11_diag_protocol_encoding_and_rejection() {
        let mut buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
        let n = encode_diag_request(
            DIAG_PROTO_VERSION_1,
            DIAG_OP_WRITE,
            DIAG_REQ_FLAG_USE_FORGED_CAP,
            101,
            b"diag-msg",
            &mut buf,
        )
        .unwrap();
        assert_eq!(n, DIAG_REQ_HEADER_LEN + 8);
        assert_eq!(
            u16::from_le_bytes([buf[10], buf[11]]),
            DIAG_REQ_FLAG_USE_FORGED_CAP
        );
        assert!(
            encode_diag_request(
                DIAG_PROTO_VERSION_1,
                DIAG_OP_WRITE,
                DIAG_REQ_FLAG_NONE,
                102,
                &[0u8; DIAG_MAX_REQ_PAYLOAD + 1],
                &mut buf,
            )
            .is_none()
        );

        let mut resp = [0u8; DIAG_RESP_HEADER_LEN];
        resp[0..4].copy_from_slice(&DIAG_PROTO_MAGIC.to_le_bytes());
        resp[4..6].copy_from_slice(&DIAG_PROTO_VERSION_1.to_le_bytes());
        resp[6..8].copy_from_slice(&DIAG_MSG_KIND_RESPONSE.to_le_bytes());
        resp[8..10].copy_from_slice(&DIAG_OP_WRITE.to_le_bytes());
        resp[10..12].copy_from_slice(&DIAG_RESP_FLAG_EFFECT_COMMITTED.to_le_bytes());
        resp[12..16].copy_from_slice(&101u32.to_le_bytes());
        resp[16..20].copy_from_slice(&DIAG_STATUS_OK.to_le_bytes());
        resp[20..24].copy_from_slice(&8u32.to_le_bytes());
        let decoded = decode_diag_response_for_request(&resp, DIAG_OP_WRITE, 101).unwrap();
        assert_eq!(decoded.request_id, 101);
        assert_eq!(decoded.status, DIAG_STATUS_OK);
        assert_eq!(decoded.flags, DIAG_RESP_FLAG_EFFECT_COMMITTED);
        assert_eq!(decoded.detail_code, 8);

        // Bad magic, wrong version, wrong kind, unknown flag, unsupported status,
        // unsupported op, zero op with OK, mismatched op/request_id, truncated length rejected.
        let mut bad = resp;
        bad[0] ^= 0xFF;
        assert!(decode_diag_response(&bad).is_none());
        let mut bad_ver = resp;
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert!(decode_diag_response(&bad_ver).is_none());
        let mut bad_kind = resp;
        bad_kind[6..8].copy_from_slice(&DIAG_MSG_KIND_REQUEST.to_le_bytes());
        assert!(decode_diag_response(&bad_kind).is_none());
        let mut bad_flag = resp;
        bad_flag[10..12].copy_from_slice(&0x0002u16.to_le_bytes());
        assert!(decode_diag_response(&bad_flag).is_none());
        let mut bad_status = resp;
        bad_status[16..20].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_diag_response(&bad_status).is_none());
        let mut bad_op = resp;
        bad_op[8..10].copy_from_slice(&77u16.to_le_bytes());
        assert!(decode_diag_response(&bad_op).is_none());
        let mut zero_op_ok = resp;
        zero_op_ok[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert!(decode_diag_response(&zero_op_ok).is_none());
        assert!(decode_diag_response_for_request(&resp, DIAG_OP_PING, 101).is_none());
        assert!(decode_diag_response_for_request(&resp, DIAG_OP_WRITE, 202).is_none());
        assert!(decode_diag_response(&resp[..DIAG_RESP_HEADER_LEN - 1]).is_none());
    }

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

    extern crate std;
    use std::boxed::Box;
    use std::collections::BTreeMap;

    struct MockPhysMem {
        pages: BTreeMap<u64, Box<PageTable>>,
    }
    impl MockPhysMem {
        fn new() -> Self {
            Self {
                pages: BTreeMap::new(),
            }
        }
    }
    impl PhysPageAccessor for MockPhysMem {
        unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
            self.pages
                .get(&phys_addr)
                .map(|b| b.as_ref())
                .ok_or(VmmError::HardwareAccessFailed)
        }
        unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
            self.pages.entry(phys_addr).or_insert_with(|| {
                Box::new(PageTable {
                    entries: [PageTableEntry::EMPTY; 512],
                })
            });
            self.pages
                .get_mut(&phys_addr)
                .map(|b| b.as_mut())
                .ok_or(VmmError::HardwareAccessFailed)
        }
    }
    struct NoopTlb(Cell<u64>);
    impl HardwareTlb for NoopTlb {
        fn read_cr3(&self) -> u64 {
            self.0.get()
        }
        fn write_cr3(&self, root_phys: u64) {
            self.0.set(root_phys);
        }
        fn invlpg(&self, _va: u64) {}
    }

    fn make_valid_static_elf() -> [u8; 0x1000 + 64] {
        let mut elf = [0u8; 0x1000 + 64];
        elf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
        elf[4] = 2; // ELFCLASS64
        elf[5] = 1; // ELFDATA2LSB
        elf[6] = 1; // EI_VERSION
        elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        elf[20..24].copy_from_slice(&1u32.to_le_bytes()); // e_version
        elf[24..32].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // e_entry
        elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        elf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
        elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

        let ph = 64;
        elf[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        elf[ph + 4..ph + 8].copy_from_slice(&(0x1u32 | 0x4u32).to_le_bytes()); // PF_R | PF_X
        elf[ph + 8..ph + 16].copy_from_slice(&0x1000u64.to_le_bytes()); // p_offset
        elf[ph + 16..ph + 24].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // p_vaddr
        elf[ph + 24..ph + 32].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // p_paddr
        elf[ph + 32..ph + 40].copy_from_slice(&16u64.to_le_bytes()); // p_filesz
        elf[ph + 40..ph + 48].copy_from_slice(&16u64.to_le_bytes()); // p_memsz
        elf[ph + 48..ph + 56].copy_from_slice(&0x1000u64.to_le_bytes()); // p_align
        elf
    }

    #[test]
    fn wp11_startup_failure_rollback_no_runnable_thread() {
        use crate::boot::{
            BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
            PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
        };
        let w = PhysAddrWidth::new(36).unwrap();
        let mut uninit = Box::<BootContract>::new_uninit();
        unsafe {
            BootContract::init_empty_at(uninit.as_mut_ptr());
        }
        let mut contract = unsafe { uninit.assume_init() };
        contract.phys_addr_width = w;
        contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
        contract.bootloader = BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 3,
        };
        contract.kernel_image = KernelImageInfo {
            phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
            virtual_base: 0xFFFF_FFFF_8000_0000,
        };
        let raw = [RawMemoryRegion {
            range: PhysRange::from_base_len(0x400_000, 128 * 4096, w).unwrap(),
            class: MemoryClass::Usable,
        }];
        let mut diags = contract.diagnostics;
        normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
        contract.diagnostics = diags;

        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();

        let mut mem = MockPhysMem::new();
        let tlb = NoopTlb(Cell::new(0));
        let layout = KernelLayoutInfo {
            text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
            rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
            data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
            kernel_phys_base: 0x200_000,
            kernel_virt_base: 0xFFFF_FFFF_8000_0000,
            hhdm_offset: 0xFFFF_8000_0000_0000,
        };
        let mut vmm = Box::new(VmmManager::uninit());
        vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
            .unwrap();
        let after_kernel = pmm.stats();
        assert_eq!(
            after_kernel.free_frames
                + after_kernel.allocated_frames
                + after_kernel.quarantined_frames,
            after_kernel.total_admitted_frames
        );

        let domains = DomainManager::new();
        let revocation = RevocationAuthority::new();
        let procs = ProcessManager::new();
        let threads = ThreadManager::new();
        let sched = Scheduler::new();
        sched.init().unwrap();

        unsafe extern "C" fn dummy_tramp() -> ! {
            loop {
                core::hint::spin_loop();
            }
        }
        #[repr(C, align(64))]
        struct TestFpuBuf([u8; 4096]);
        let mut fpu_buf_a = TestFpuBuf([0u8; 4096]);
        let mut fpu_buf_b = TestFpuBuf([0u8; 4096]);
        let mut fpu_buf_c = TestFpuBuf([0u8; 4096]);
        let mut fpu_buf_d = TestFpuBuf([0u8; 4096]);
        let make_test_fpu = |pmm: &mut PmmAllocator, buf: &mut [u8]| {
            let ext = pmm.allocate_frames(1, 1).unwrap();
            crate::arch::x86_64::fpu::FpuStateHandle::from_test_buffer(
                ext,
                buf,
                512,
                crate::arch::x86_64::fpu::SaveMode::Fxsave,
                0,
                0,
            )
            .unwrap()
        };

        // 0. D8: Missing FpuStateHandle rejected BEFORE allocating any resource.
        let valid_elf = make_valid_static_elf();
        let no_fpu_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1101,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: None,
            },
        )
        .unwrap_err();
        assert_eq!(no_fpu_err.primary, LoadError::MissingFpuState);
        assert!(no_fpu_err.process.is_none());
        assert_eq!(pmm.stats().allocated_frames, after_kernel.allocated_frames);

        // 1. Pre-allocation rejection on malformed ELF leaves state & accounting untouched.
        let bad_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_a.0);
        let bad_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1102,
                elf_bytes: b"NOT_AN_ELF",
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(bad_fpu),
            },
        )
        .unwrap_err();
        assert!(matches!(bad_err.primary, LoadError::Elf(_)));
        assert!(bad_err.cleanup.extent_quarantined);
        assert_eq!(bad_err.unresolved_extent_count, 1);
        assert!(bad_err.process.is_none());
        assert!(fpu_buf_a.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
        let after_bad = pmm.stats();
        // `bad_fpu` held 1 frame and was scrubbed & quarantined inside the loader on rejection.
        assert_eq!(after_bad.allocated_frames, after_kernel.allocated_frames);
        assert_eq!(
            after_bad.quarantined_frames,
            after_kernel.quarantined_frames + 1
        );
        assert_eq!(
            after_bad.free_frames + after_bad.allocated_frames + after_bad.quarantined_frames,
            after_kernel.total_admitted_frames
        );
        assert_eq!(sched.runnable_count().unwrap(), 0);
        let after_step1 = pmm.stats();

        // 2. Genuine partial-startup rollback: valid ELF passes validation, creates
        //    AddressSpace, maps segments/stack/bootinfo, creates Process/Domain/Thread,
        //    publishes & pins AddressSpace, then fails deterministically at
        //    `initialize_user_thread` due to an invalid Kernel stack descriptor.
        //    T-H05: FpuStateHandle is scrubbed & explicitly quarantined on rollback.
        let partial_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_a.0);
        let partial_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1103,
                elf_bytes: &valid_elf,
                hhdm_offset: 0, // host test skips HHDM writes
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(partial_fpu),
            },
        )
        .unwrap_err();
        assert_eq!(partial_err.primary, LoadError::ThreadInitFailed);
        assert!(partial_err.cleanup.extent_quarantined);
        assert_eq!(partial_err.unresolved_extent_count, 1);
        assert!(fpu_buf_a.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
        let aborted_pid = partial_err.process.expect("process was allocated");
        assert!(procs.discover_ready(aborted_pid).is_err());
        assert_eq!(sched.runnable_count().unwrap(), 0);

        // Complete PMM conservation: 6 mapped frames remain allocated, 1 FPU frame quarantined.
        let after_partial = pmm.stats();
        assert_eq!(
            after_partial.free_frames
                + after_partial.allocated_frames
                + after_partial.quarantined_frames,
            after_kernel.total_admitted_frames
        );
        assert_eq!(
            after_partial.allocated_frames,
            after_step1.allocated_frames + 6
        );
        assert_eq!(
            after_partial.quarantined_frames,
            after_step1.quarantined_frames + 1
        );
        assert_eq!(after_partial.free_frames, after_step1.free_frames - 7);

        // 3. Deterministic post-allocation `vmm.destroy_preserving()` failure:
        //    First count exact `page_mut` calls needed for a load that reaches
        //    `initialize_user_thread` (AddressSpace + PT_LOAD + stack + bootinfo + publish).
        struct CountingPhysMem<'a> {
            inner: &'a mut MockPhysMem,
            mut_calls: Cell<usize>,
            fail_at_mut: usize,
        }
        impl PhysPageAccessor for CountingPhysMem<'_> {
            unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
                if self.fail_at_mut > 0 && self.mut_calls.get() >= self.fail_at_mut {
                    return Err(VmmError::HardwareAccessFailed);
                }
                unsafe { self.inner.page_ref(phys_addr) }
            }
            unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
                let next = self.mut_calls.get() + 1;
                self.mut_calls.set(next);
                if self.fail_at_mut > 0 && next >= self.fail_at_mut {
                    return Err(VmmError::HardwareAccessFailed);
                }
                unsafe { self.inner.page_mut(phys_addr) }
            }
        }
        let count_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_b.0);
        let mut counting_mem = CountingPhysMem {
            inner: &mut mem,
            mut_calls: Cell::new(0),
            fail_at_mut: 0,
        };
        let count_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut counting_mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1104,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(count_fpu),
            },
        )
        .unwrap_err();
        assert_eq!(count_err.primary, LoadError::ThreadInitFailed);
        let total_muts_with_destroy = counting_mem.mut_calls.get();
        assert!(total_muts_with_destroy > 1);
        let before_destroy_fail = pmm.stats();

        // Fail on the last `page_mut` call so AddressSpace creation, all 3 user extent
        // mappings, and `publish` succeed, `initialize_user_thread` fails, AND
        // `vmm.destroy_preserving()` itself fails during rollback!
        let destroy_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_c.0);
        let mut destroy_fail_mem = CountingPhysMem {
            inner: &mut mem,
            mut_calls: Cell::new(0),
            fail_at_mut: total_muts_with_destroy,
        };
        let destroy_fail_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut destroy_fail_mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1105,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(destroy_fpu),
            },
        )
        .unwrap_err();
        assert_eq!(destroy_fail_err.primary, LoadError::ThreadInitFailed);
        assert!(destroy_fail_err.cleanup.destroy_failed);
        let retained_as = destroy_fail_err
            .unresolved_address_space
            .expect("failed vmm.destroy must retain AddressSpaceHandle");
        assert_eq!(retained_as.root_phys().len(), 4096);
        let failed_pid = destroy_fail_err.process.expect("process was allocated");
        assert!(procs.discover_ready(failed_pid).is_err());
        assert_eq!(sched.runnable_count().unwrap(), 0);
        let after_destroy_fail = pmm.stats();
        assert_eq!(
            after_destroy_fail.free_frames
                + after_destroy_fail.allocated_frames
                + after_destroy_fail.quarantined_frames,
            after_kernel.total_admitted_frames
        );
        assert!(after_destroy_fail.allocated_frames > before_destroy_fail.allocated_frames);

        // 4. Deterministic quarantined `FrameExtentHandle` retention on `VmmMapFailed`.
        let map_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_d.0);
        let mut fail_map_mem = CountingPhysMem {
            inner: &mut mem,
            mut_calls: Cell::new(0),
            fail_at_mut: 5,
        };
        let compound_err = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut fail_map_mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            LoadUserParams {
                service_tag: 0x1106,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 0,
                    top: 0,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(map_fpu),
            },
        )
        .unwrap_err();
        assert_eq!(compound_err.primary, LoadError::VmmMapFailed);
        assert!(compound_err.cleanup.extent_quarantined);
        assert_eq!(compound_err.unresolved_extent_count, 2);
        assert!(matches!(
            compound_err.unresolved_extents[0],
            Some(UnresolvedExtent::Quarantined(ref h)) if h.frame_count() >= 1
        ));
        assert!(matches!(
            compound_err.unresolved_extents[1],
            Some(UnresolvedExtent::Quarantined(ref h)) if h.frame_count() == 1
        ));
        assert!(fpu_buf_d.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
        assert_eq!(sched.runnable_count().unwrap(), 0);
        let after_compound = pmm.stats();
        assert_eq!(
            after_compound.free_frames
                + after_compound.allocated_frames
                + after_compound.quarantined_frames,
            after_kernel.total_admitted_frames
        );
        // Both uncertain extents (mapped segment + FPU state) are explicitly quarantined.
        assert!(after_compound.quarantined_frames >= after_destroy_fail.quarantined_frames + 2);
    }

    #[test]
    fn th10_load_and_spawn_denies_savemode_none_and_unready_with_pmm_conservation() {
        use crate::arch::x86_64::fpu::{
            FpCpuSnapshot, FpuCpuState, FpuStateHandle, LEAF1_ECX_AVX, LEAF1_ECX_SSE3,
            LEAF1_ECX_SSE4_1, LEAF1_ECX_SSE4_2, LEAF1_ECX_SSSE3, LEAF1_ECX_XSAVE, LEAF1_EDX_FPU,
            LEAF1_EDX_FXSR, LEAF1_EDX_MMX, LEAF1_EDX_SSE, LEAF1_EDX_SSE2, LEAF7_EBX_AVX2,
            LEAFD1_EAX_XSAVEOPT, MAX_SUPPORTED_XSAVE_SIZE, SaveMode, XCR0_AVX, XCR0_SSE, XCR0_X87,
            XsaveComponent, parse_fp_hardware_caps, plan_fp_init,
        };
        use crate::boot::{
            BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
            PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
        };

        let w = PhysAddrWidth::new(36).unwrap();
        let mut uninit = Box::<BootContract>::new_uninit();
        unsafe { BootContract::init_empty_at(uninit.as_mut_ptr()) };
        let mut contract = unsafe { uninit.assume_init() };
        contract.phys_addr_width = w;
        contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
        contract.bootloader = BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 3,
        };
        contract.kernel_image = KernelImageInfo {
            phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
            virtual_base: 0xFFFF_FFFF_8000_0000,
        };
        let raw = [RawMemoryRegion {
            range: PhysRange::from_base_len(0x400_000, 128 * 4096, w).unwrap(),
            class: MemoryClass::Usable,
        }];
        let mut diags = contract.diagnostics;
        normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
        contract.diagnostics = diags;

        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();
        let mut mem = MockPhysMem::new();
        let tlb = NoopTlb(Cell::new(0));
        let layout = KernelLayoutInfo {
            text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
            rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
            data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
            kernel_phys_base: 0x200_000,
            kernel_virt_base: 0xFFFF_FFFF_8000_0000,
            hhdm_offset: 0xFFFF_8000_0000_0000,
        };
        let mut vmm = Box::new(VmmManager::uninit());
        vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
            .unwrap();
        let domains = DomainManager::new();
        let revocation = RevocationAuthority::new();
        let procs = ProcessManager::new();
        let threads = ThreadManager::new();
        let sched = Scheduler::new();
        sched.init().unwrap();
        let valid_elf = make_valid_static_elf();

        unsafe extern "C" fn dummy_tramp() -> ! {
            loop {
                core::hint::spin_loop();
            }
        }
        let mk_binfo = || crate::syscall::UserBootInfo {
            size: 64,
            version: ABI_VERSION_1,
            abi_version: ABI_VERSION_1,
            flags: 0,
            diag_handle: 0,
            diag_cap: 0,
            ipc_ep_handle: 0,
            ipc_ep_cap: 0,
            heap_base: 0,
            reserved: 0,
        };
        let mk_params = |fpu_state: Option<FpuStateHandle>| LoadUserParams {
            service_tag: 0x1310,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: mk_binfo(),
            fpu_state,
        };

        // 1. Unready FpuCpuState denies admission before any allocation.
        let unready = FpuCpuState::uninit();
        let before = pmm.stats();
        let err = load_and_spawn_user_process_checked(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            &unready,
            mk_params(None),
        )
        .unwrap_err();
        assert_eq!(err.primary, LoadError::MissingFpuState);
        assert!(err.process.is_none());
        assert_eq!(pmm.stats(), before);
        assert_eq!(sched.runnable_count().unwrap(), 0);

        // 2. Finalized SaveMode::None denies admission with zero allocation.
        let none_snap = FpCpuSnapshot {
            max_basic_leaf: 1,
            max_ext_leaf: 0x8000_0008,
            vendor: *b"GenuineIntel",
            leaf1_edx: LEAF1_EDX_FPU | LEAF1_EDX_SSE | LEAF1_EDX_SSE2, // no FXSR
            leaf1_ecx: 0,
            leaf7_ebx: 0,
            leafd0_eax: 0,
            leafd0_ebx: 0,
            leafd0_ecx: 0,
            leafd0_edx: 0,
            leafd1_eax: 0,
            avx_component: None,
            ext8_ebx: 0,
            cr0: 0,
            cr4: 0,
        };
        let none_cpu = FpuCpuState::uninit();
        none_cpu
            .publish_once(
                &plan_fp_init(
                    &parse_fp_hardware_caps(&none_snap),
                    0,
                    MAX_SUPPORTED_XSAVE_SIZE,
                ),
                0,
            )
            .unwrap();
        let err_none = load_and_spawn_user_process_checked(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            &none_cpu,
            mk_params(None),
        )
        .unwrap_err();
        assert_eq!(err_none.primary, LoadError::MissingFpuState);
        assert!(err_none.process.is_none());
        assert_eq!(pmm.stats(), before);

        // 3. SaveMode::None with caller-supplied FpuStateHandle scrubs & quarantines it.
        #[repr(C, align(64))]
        struct AlignedBuf([u8; 4096]);
        let mut buf = AlignedBuf([0xCCu8; 4096]);
        let ext = pmm.allocate_frames(1, 1).unwrap();
        let fh =
            FpuStateHandle::from_test_buffer(ext, &mut buf.0, 512, SaveMode::Fxsave, 0, 0).unwrap();
        let err_fh = load_and_spawn_user_process_checked(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            &none_cpu,
            mk_params(Some(fh)),
        )
        .unwrap_err();
        assert_eq!(err_fh.primary, LoadError::MissingFpuState);
        assert!(err_fh.cleanup.extent_quarantined);
        assert_eq!(err_fh.unresolved_extent_count, 1);
        assert!(buf.0.iter().all(|&b| b == 0));
        assert_eq!(pmm.stats().allocated_frames, before.allocated_frames);
        assert_eq!(
            pmm.stats().quarantined_frames,
            before.quarantined_frames + 1
        );

        // 4. Mode mismatch (Fxsave handle vs Xsaveopt CPU) rejected before allocation.
        let xsave_snap = FpCpuSnapshot {
            max_basic_leaf: 0x0D,
            max_ext_leaf: 0x8000_0008,
            vendor: *b"GenuineIntel",
            leaf1_edx: LEAF1_EDX_FPU
                | LEAF1_EDX_MMX
                | LEAF1_EDX_FXSR
                | LEAF1_EDX_SSE
                | LEAF1_EDX_SSE2,
            leaf1_ecx: LEAF1_ECX_SSE3
                | LEAF1_ECX_SSSE3
                | LEAF1_ECX_SSE4_1
                | LEAF1_ECX_SSE4_2
                | LEAF1_ECX_XSAVE
                | LEAF1_ECX_AVX,
            leaf7_ebx: LEAF7_EBX_AVX2,
            leafd0_eax: (XCR0_X87 | XCR0_SSE | XCR0_AVX) as u32,
            leafd0_ebx: 576,
            leafd0_ecx: 832,
            leafd0_edx: 0,
            leafd1_eax: LEAFD1_EAX_XSAVEOPT,
            avx_component: Some(XsaveComponent {
                index: 2,
                size: 256,
                offset: 576,
                ecx: 0,
            }),
            ext8_ebx: 0,
            cr0: 0,
            cr4: 0,
        };
        let xsave_cpu = FpuCpuState::uninit();
        xsave_cpu
            .publish_once(
                &plan_fp_init(
                    &parse_fp_hardware_caps(&xsave_snap),
                    0,
                    MAX_SUPPORTED_XSAVE_SIZE,
                ),
                832,
            )
            .unwrap();
        let before_mismatch = pmm.stats();
        let ext2 = pmm.allocate_frames(1, 1).unwrap();
        let fh2 = FpuStateHandle::from_test_buffer(ext2, &mut buf.0, 512, SaveMode::Fxsave, 0, 0)
            .unwrap();
        let err_mismatch = load_and_spawn_user_process_checked(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched,
            &xsave_cpu,
            mk_params(Some(fh2)),
        )
        .unwrap_err();
        assert_eq!(err_mismatch.primary, LoadError::MissingFpuState);
        assert!(err_mismatch.cleanup.extent_quarantined);
        assert!(buf.0.iter().all(|&b| b == 0));
        assert_eq!(
            pmm.stats().allocated_frames,
            before_mismatch.allocated_frames
        );
        assert_eq!(
            pmm.stats().quarantined_frames,
            before_mismatch.quarantined_frames + 1
        );
    }

    #[test]
    fn wp13_process_loader_rollback_unpins_and_aborts_on_init_and_commit_failures() {
        use crate::arch::x86_64::fpu::{FpuStateHandle, SaveMode};
        use crate::boot::{
            BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
            PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
        };
        use crate::thread::MAX_THREADS;

        let w = PhysAddrWidth::new(36).unwrap();
        let mut uninit = Box::<BootContract>::new_uninit();
        unsafe { BootContract::init_empty_at(uninit.as_mut_ptr()) };
        let mut contract = unsafe { uninit.assume_init() };
        contract.phys_addr_width = w;
        contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
        contract.bootloader = BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 3,
        };
        contract.kernel_image = KernelImageInfo {
            phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
            virtual_base: 0xFFFF_FFFF_8000_0000,
        };
        let raw = [RawMemoryRegion {
            range: PhysRange::from_base_len(0x400_000, 256 * 4096, w).unwrap(),
            class: MemoryClass::Usable,
        }];
        let mut diags = contract.diagnostics;
        normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
        contract.diagnostics = diags;

        let mut pmm = Box::new(PmmAllocator::uninit());
        pmm.init_from_boot_contract(&contract).unwrap();
        let mut mem = MockPhysMem::new();
        let tlb = NoopTlb(Cell::new(0));
        let layout = KernelLayoutInfo {
            text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
            rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
            data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
            kernel_phys_base: 0x200_000,
            kernel_virt_base: 0xFFFF_FFFF_8000_0000,
            hhdm_offset: 0xFFFF_8000_0000_0000,
        };
        let mut vmm = Box::new(VmmManager::uninit());
        vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
            .unwrap();
        let valid_elf = make_valid_static_elf();

        unsafe extern "C" fn dummy_tramp() -> ! {
            loop {
                core::hint::spin_loop();
            }
        }
        #[repr(C, align(64))]
        struct AlignedBuf([u8; 4096]);
        #[repr(C, align(16))]
        struct AlignedStack([u8; 32 * 1024]);
        let mut fpu_buf = AlignedBuf([0xAAu8; 4096]);
        let mut kstack_buf = Box::new(AlignedStack([0u8; 32 * 1024]));
        let ks_bot = kstack_buf.0.as_mut_ptr() as usize;
        let ks_top = ks_bot + kstack_buf.0.len();

        // A. Failure at commit_process (uninitialized Scheduler): must unpin AddressSpacePin
        //    before vmm.destroy_preserving, scrub/quarantine FPU handle, and abort Thread/Domain/Process!
        let domains = DomainManager::new();
        let revocation = RevocationAuthority::new();
        let procs = ProcessManager::new();
        let threads = ThreadManager::new();
        let sched_uninit = Scheduler::new();
        let ext_a = pmm.allocate_frames(1, 1).unwrap();
        let fh_a =
            FpuStateHandle::from_test_buffer(ext_a, &mut fpu_buf.0, 512, SaveMode::Fxsave, 0, 0)
                .unwrap();
        let err_commit = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched_uninit,
            LoadUserParams {
                service_tag: 0x1320,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: ks_bot,
                    top: ks_top,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(fh_a),
            },
        )
        .unwrap_err();
        assert_eq!(err_commit.primary, LoadError::ProcessCreateFailed);
        assert!(!err_commit.cleanup.unpin_failed);
        assert!(!err_commit.cleanup.destroy_failed);
        assert!(!err_commit.cleanup.abort_failed);
        assert!(err_commit.unresolved_address_space.is_none());
        assert!(err_commit.cleanup.extent_quarantined);
        assert!(fpu_buf.0.iter().all(|&b| b == 0));

        // Prove zero ThreadSlot leak: all MAX_THREADS slots remain allocatable.
        let kw = domains.create_kernel_worker_context().unwrap();
        let mut tids = std::vec::Vec::new();
        for _ in 0..MAX_THREADS {
            tids.push(
                threads
                    .allocate_thread(&domains, kw.domain_id, None, ThreadPriority::Normal)
                    .unwrap(),
            );
        }
        for t in tids {
            let _ = threads.abort_uncommitted(t).unwrap();
        }

        // B. Failure at initialize_user_thread (misaligned kstack): must abort unattached
        //    ThreadSlot so all MAX_THREADS slots remain allocatable.
        let sched_ok = Scheduler::new();
        sched_ok.init().unwrap();
        let ext_b = pmm.allocate_frames(1, 1).unwrap();
        let fh_b =
            FpuStateHandle::from_test_buffer(ext_b, &mut fpu_buf.0, 512, SaveMode::Fxsave, 0, 0)
                .unwrap();
        let err_init = load_and_spawn_user_process(
            &mut pmm,
            &mut vmm,
            &mut mem,
            &tlb,
            &domains,
            &revocation,
            &procs,
            &threads,
            &sched_ok,
            LoadUserParams {
                service_tag: 0x1321,
                elf_bytes: &valid_elf,
                hhdm_offset: 0,
                kstack: KernelStackDescriptor {
                    bottom: 1,
                    top: 1,
                    backing: None,
                },
                trampoline: dummy_tramp,
                user_enter: 0,
                priority: ThreadPriority::Normal,
                boot_info: crate::syscall::UserBootInfo {
                    size: 64,
                    version: ABI_VERSION_1,
                    abi_version: ABI_VERSION_1,
                    flags: 0,
                    diag_handle: 0,
                    diag_cap: 0,
                    ipc_ep_handle: 0,
                    ipc_ep_cap: 0,
                    heap_base: 0,
                    reserved: 0,
                },
                fpu_state: Some(fh_b),
            },
        )
        .unwrap_err();
        assert_eq!(err_init.primary, LoadError::ThreadInitFailed);
        assert!(!err_init.cleanup.unpin_failed);
        assert!(!err_init.cleanup.destroy_failed);
        assert!(!err_init.cleanup.abort_failed);
        assert!(err_init.unresolved_address_space.is_none());
        assert!(err_init.cleanup.extent_quarantined);
        assert!(fpu_buf.0.iter().all(|&b| b == 0));

        let mut tids2 = std::vec::Vec::new();
        for _ in 0..MAX_THREADS {
            tids2.push(
                threads
                    .allocate_thread(&domains, kw.domain_id, None, ThreadPriority::Normal)
                    .unwrap(),
            );
        }
        for t in tids2 {
            let _ = threads.abort_uncommitted(t).unwrap();
        }
    }
}
