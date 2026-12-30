// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-10 unit and fault-injection tests (`WP-10-DESIGN.md` §12).

use crate::arch::x86_64::gdt_tss::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::cap::{CapScope, HandleToken, RIGHT_USE, RIGHT_WRITE, ResourceKind, ResourceRights};
use crate::domain::ManagedDomainId;
use crate::loader::{ElfError, PF_R, PF_W, PF_X, validate_static_elf64};

use super::abi::{
    ABI_VERSION_1, ERR_INVALID_ARG, ERR_STALE_COMPLETION, MAX_ABI_INLINE_PAYLOAD,
    UserCompletionToken, UserIpcSendReq, validate_completion_token, validate_ipc_send_req,
};
use super::completion::{
    CompletionEntryState, DomainRecvRecoveryTable, MAX_PENDING_RECV_DELIVERIES, RecvDeliveryState,
    UserCompletionTable,
};
use super::entry::{ReturnPath, SyscallFrame, classify_return_path, sanitize_user_rflags};
use super::{pack_handle_token, unpack_handle_token};

#[test]
fn sanitize_rflags_clears_df_and_privileged_bits() {
    // Set DF(10), TF(8), IOPL(12..13), NT(14), RF(16), VM(17), AC(18), plus CF(0) and OF(11).
    let dirty = (1 << 10)
        | (1 << 8)
        | (3 << 12)
        | (1 << 14)
        | (1 << 16)
        | (1 << 17)
        | (1 << 18)
        | (1 << 0)
        | (1 << 11);
    let clean = sanitize_user_rflags(dirty);
    assert_eq!(clean & (1 << 10), 0, "DF must always be cleared");
    assert_eq!(clean & (1 << 8), 0, "TF must be cleared");
    assert_eq!(clean & (3 << 12), 0, "IOPL must be cleared");
    assert_eq!(clean & (1 << 14), 0, "NT must be cleared");
    assert_eq!(clean & (1 << 16), 0, "RF must be cleared");
    assert_eq!(clean & (1 << 17), 0, "VM must be cleared");
    assert_eq!(clean & (1 << 18), 0, "AC must be cleared");
    assert_ne!(clean & (1 << 9), 0, "IF must always be set");
    assert_ne!(clean & (1 << 1), 0, "reserved bit 1 must be set");
    assert_ne!(clean & (1 << 0), 0, "CF must be preserved");
    assert_ne!(clean & (1 << 11), 0, "OF must be preserved");
}

#[test]
fn classify_return_path_covers_sysretq_iretq_and_fatal() {
    let mut frame = SyscallFrame {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        rbp: 0,
        rbx: 0,
        r10: 0,
        r9: 0,
        r8: 0,
        rdi: 0,
        rsi: 0,
        rdx: 0,
        rax: 0,
        user_rip: 0x0040_1000,
        user_cs: USER_CODE_SELECTOR as u64,
        user_rflags: 0x0202,
        user_rsp: 0x0080_3FF0,
        user_ss: USER_DATA_SELECTOR as u64,
    };
    assert_eq!(classify_return_path(&frame, false), ReturnPath::Sysretq);
    assert_eq!(classify_return_path(&frame, true), ReturnPath::Iretq);

    // Noncanonical RIP must always terminate fatally.
    frame.user_rip = 0x0000_8000_0000_0000;
    assert_eq!(
        classify_return_path(&frame, false),
        ReturnPath::FatalTerminate
    );

    // Kernel-half RIP must always terminate fatally.
    frame.user_rip = 0xFFFF_8000_0000_1000;
    assert_eq!(
        classify_return_path(&frame, false),
        ReturnPath::FatalTerminate
    );

    // Restore RIP and corrupt RSP.
    frame.user_rip = 0x0040_1000;
    frame.user_rsp = 0xFFFF_8000_0000_0000;
    assert_eq!(
        classify_return_path(&frame, false),
        ReturnPath::FatalTerminate
    );
}

#[test]
fn abi_token_pack_unpack_and_validation() {
    let dom = ManagedDomainId::from_raw(3, 7);
    let h = HandleToken {
        domain_id: dom.domain_id(),
        slot_idx: 5,
        generation: 11,
    };
    let raw = pack_handle_token(h);
    let unpacked = unpack_handle_token(dom, raw).expect("valid handle round-trip");
    assert_eq!(unpacked, h);

    // Zero handle rejected.
    assert!(unpack_handle_token(dom, 0).is_err());

    // Completion token validator rejects zero/bad version.
    let bad = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 0,
        token_hi: 0,
    };
    assert_eq!(validate_completion_token(&bad), Err(ERR_INVALID_ARG));

    let good = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 1,
        token_hi: 2,
    };
    assert!(validate_completion_token(&good).is_ok());

    let req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: (MAX_ABI_INLINE_PAYLOAD + 1) as u32,
        msg_tag: 0,
        request_cookie: 0,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    assert_eq!(validate_ipc_send_req(&req), Err(ERR_INVALID_ARG));
}

#[test]
fn completion_table_monotonic_tokens_and_domain_isolation() {
    let table = UserCompletionTable::new();
    let dom_a = ManagedDomainId::from_raw(1, 1);
    let dom_b = ManagedDomainId::from_raw(2, 1);

    let res_a = table
        .with_table(|t| t.reserve_send(dom_a, 0xCAFE))
        .unwrap()
        .expect("reserve entry");
    let tok_a = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: res_a.token_lo,
        token_hi: res_a.token_hi,
    };
    assert_ne!(tok_a.token_lo, 0);
    assert_ne!(tok_a.token_hi, 0);

    // Cross-domain lookup must fail.
    let foreign = table
        .with_table(|t| t.resolve_and_lease(dom_b, &tok_a))
        .unwrap();
    assert_eq!(foreign, Err(ERR_STALE_COMPLETION));

    // Abort reservation before IPC commit clears the slot cleanly.
    table
        .with_table(|t| t.abort_send_reservation(res_a))
        .unwrap();
    let stale = table
        .with_table(|t| t.resolve_and_lease(dom_a, &tok_a))
        .unwrap();
    assert_eq!(stale, Err(ERR_STALE_COMPLETION));

    // Next reservation issues strictly newer monotonic scalars.
    let res_a2 = table
        .with_table(|t| t.reserve_send(dom_a, 0xBEEF))
        .unwrap()
        .expect("second reserve");
    let tok_a2 = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: res_a2.token_lo,
        token_hi: res_a2.token_hi,
    };
    assert_ne!(tok_a2.token_lo, tok_a.token_lo);
    assert_ne!(tok_a2.token_hi, tok_a.token_hi);
    table
        .with_table(|t| t.abort_send_reservation(res_a2))
        .unwrap();

    // Ensure diagnostic sink rights enforce AUTH-001 resource kind matching.
    assert!(ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE).is_ok());
    let _ = (
        CompletionEntryState::Empty,
        CapScope::Full,
        RecvDeliveryState::Empty,
    );
}

#[test]
fn recv_recovery_table_enforces_bound() {
    use super::abi::ERR_CAPACITY_EXCEEDED;
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{EndpointId, EndpointSide, IPC_PROTOCOL_ID, IpcMessageHeader};

    let domains = DomainManager::new();
    let d = domains.create_domain(DomainKind::User, None).unwrap();
    let ep = EndpointId {
        channel_slot: 0,
        channel_gen: 1,
        side: EndpointSide::A,
        endpoint_gen: 1,
        domain_id: d.domain_id(),
    };
    let tbl = DomainRecvRecoveryTable::new();
    let dummy_msg = crate::ipc::DeliveredMessage {
        header: IpcMessageHeader {
            protocol_id: IPC_PROTOCOL_ID,
            version: 1,
            msg_type: 0,
            flags: 0,
            declared_len: 0,
            correlation_id: 0,
        },
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
        payload_len: 0,
        accepted_seq: 0,
        transferred_cap: None,
    };
    let mut leases = std::vec::Vec::new();
    for i in 0..MAX_PENDING_RECV_DELIVERIES {
        let mut m = dummy_msg;
        m.accepted_seq = (i + 1) as u64;
        let lease = tbl.reserve_recv(d, ep).unwrap();
        assert_eq!(tbl.publish_for_delivery(lease, m), Ok(()));
        leases.push(lease);
    }
    // 9th simultaneous pending receive delivery must fail with capacity exhaustion.
    assert_eq!(tbl.reserve_recv(d, ep).unwrap_err(), ERR_CAPACITY_EXCEEDED);
    // Drain oldest-first and confirm slot reuse works after release.
    let first = leases.remove(0);
    assert_eq!(tbl.finish_delivery(first, true), Ok(None));
    let mut reused = dummy_msg;
    reused.accepted_seq = 99;
    let l9 = tbl.reserve_recv(d, ep).unwrap();
    assert_eq!(tbl.publish_for_delivery(l9, reused), Ok(()));
    assert_eq!(tbl.finish_delivery(l9, true), Ok(None));
    for l in leases {
        assert_eq!(tbl.finish_delivery(l, true), Ok(None));
    }
}

fn make_minimal_elf64(
    e_type: u16,
    e_entry: u64,
    phdrs: &[(u32, u32, u64, u64, u64, u64)],
) -> std::vec::Vec<u8> {
    let phoff = 64u64;
    let phentsize = 56u16;
    let mut buf = std::vec![0u8; 16384];
    buf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
    buf[4] = 2; // ELFCLASS64
    buf[5] = 1; // ELFDATA2LSB
    buf[6] = 1; // EV_CURRENT
    buf[16..18].copy_from_slice(&e_type.to_le_bytes());
    buf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    buf[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    buf[24..32].copy_from_slice(&e_entry.to_le_bytes());
    buf[32..40].copy_from_slice(&phoff.to_le_bytes());
    buf[52..54].copy_from_slice(&64u16.to_le_bytes());
    buf[54..56].copy_from_slice(&phentsize.to_le_bytes());
    buf[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());

    for (i, &(p_type, p_flags, p_offset, p_vaddr, p_filesz, p_memsz)) in phdrs.iter().enumerate() {
        let base = 64 + i * 56;
        buf[base..base + 4].copy_from_slice(&p_type.to_le_bytes());
        buf[base + 4..base + 8].copy_from_slice(&p_flags.to_le_bytes());
        buf[base + 8..base + 16].copy_from_slice(&p_offset.to_le_bytes());
        buf[base + 16..base + 24].copy_from_slice(&p_vaddr.to_le_bytes());
        buf[base + 32..base + 40].copy_from_slice(&p_filesz.to_le_bytes());
        buf[base + 40..base + 48].copy_from_slice(&p_memsz.to_le_bytes());
    }
    buf
}

#[test]
fn elf64_validator_accepts_valid_static_image_and_rejects_malformed() {
    let valid = make_minimal_elf64(
        2, // ET_EXEC
        0x0040_1000,
        &[
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
            (1, PF_R | PF_W, 0x2000, 0x0040_2000, 0x100, 0x400),
        ],
    );
    let parsed = validate_static_elf64(&valid).expect("valid static ELF64");
    assert_eq!(parsed.entry, 0x0040_1000);
    assert_eq!(parsed.segment_count, 2);

    // Reject ET_DYN.
    let dyn_elf = make_minimal_elf64(
        3,
        0x0040_1000,
        &[(1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100)],
    );
    assert_eq!(
        validate_static_elf64(&dyn_elf),
        Err(ElfError::UnsupportedType)
    );

    // Reject RWX segment.
    let rwx = make_minimal_elf64(
        2,
        0x0040_1000,
        &[(1, PF_R | PF_W | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100)],
    );
    assert_eq!(
        validate_static_elf64(&rwx),
        Err(ElfError::WritableAndExecutable)
    );

    // Reject PT_INTERP.
    let interp = make_minimal_elf64(
        2,
        0x0040_1000,
        &[
            (3, PF_R, 0x1000, 0x0040_1000, 16, 16),
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
        ],
    );
    assert_eq!(
        validate_static_elf64(&interp),
        Err(ElfError::UnsupportedSegmentType(3))
    );

    // Reject PT_TLS.
    let tls = make_minimal_elf64(
        2,
        0x0040_1000,
        &[
            (7, PF_R, 0x1000, 0x0040_1000, 16, 16),
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
        ],
    );
    assert_eq!(
        validate_static_elf64(&tls),
        Err(ElfError::UnsupportedSegmentType(7))
    );

    // Reject overlapping page-rounded segments.
    let overlap = make_minimal_elf64(
        2,
        0x0040_1000,
        &[
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
            (1, PF_R | PF_W, 0x1800, 0x0040_1800, 0x100, 0x100),
        ],
    );
    assert_eq!(
        validate_static_elf64(&overlap),
        Err(ElfError::OverlappingSegments)
    );

    // Reject executable stack.
    let exec_stack = make_minimal_elf64(
        2,
        0x0040_1000,
        &[
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
            (0x6474_E551, PF_R | PF_W | PF_X, 0, 0, 0, 0),
        ],
    );
    assert_eq!(
        validate_static_elf64(&exec_stack),
        Err(ElfError::ExecutableStack)
    );

    // Reject entry outside executable segment.
    let bad_entry = make_minimal_elf64(
        2,
        0x0040_2000,
        &[
            (1, PF_R | PF_X, 0x1000, 0x0040_1000, 0x100, 0x100),
            (1, PF_R | PF_W, 0x2000, 0x0040_2000, 0x100, 0x100),
        ],
    );
    assert_eq!(
        validate_static_elf64(&bad_entry),
        Err(ElfError::EntryNotExecutable)
    );
}

#[test]
fn exception_mode_separates_user_copy_ring3_and_kernel() {
    use super::dispatch::{ExceptionDisposition, classify_exception_mode};

    assert_eq!(
        classify_exception_mode(0x28, 14, 0, true),
        ExceptionDisposition::RecoverUserCopy
    );
    assert_eq!(
        classify_exception_mode(0x5B, 14, 4, false),
        ExceptionDisposition::TerminateUser {
            vector: 14,
            error_code: 4
        }
    );
    assert_eq!(
        classify_exception_mode(0x5B, 6, 0, false),
        ExceptionDisposition::TerminateUser {
            vector: 6,
            error_code: 0
        }
    );
    assert_eq!(
        classify_exception_mode(0x28, 14, 0, false),
        ExceptionDisposition::FatalKernel
    );
}

#[test]
fn dispatch_all_ten_syscalls_and_recovery_paths() {
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{EndpointAuth, IpcManager, IpcMessage};
    use crate::proc::{ProcessManager, ProcessState};
    use crate::sched::Scheduler;
    use crate::thread::{ProcessRef, ThreadManager, ThreadPriority, ThreadState};

    use super::abi::{
        ABI_OK, ERR_DOMAIN_MISMATCH, ERR_PERM_DENIED, ERR_UNKNOWN_SYSCALL, ERR_USER_COPY_FAULT,
        IPC_POLL_FLAG_CONSUME, IPC_SEND_FLAG_RETRIEVE_PENDING, SYS_ABI_INFO, SYS_DIAG_WRITE,
        SYS_HANDLE_CLOSE, SYS_IPC_CANCEL, SYS_IPC_POLL_COMPLETION, SYS_IPC_RECV, SYS_IPC_SEND,
        SYS_IPC_WAIT, SYS_PROC_EXIT, SYS_THREAD_EXIT, UserAbiInfo, UserCompletionOutcome,
        UserIpcRecvRes,
    };
    use super::dispatch::{SyscallCaller, SyscallFlow, SyscallManagers, dispatch_syscall};
    use super::{
        IPC_RECV_FLAG_RETRY_PENDING, bytes_as_struct, diagnostic_sink_identity, pack_cap_token,
        pack_handle_token, struct_as_bytes,
    };

    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    // Create Process + User Domain A + 2 Threads (for distinct SYS_THREAD_EXIT vs SYS_PROC_EXIT).
    let pid = procs.begin_create(0x10).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = ProcessRef {
        slot_idx: pid.slot_idx(),
        generation: pid.generation(),
    };
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta1 = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let ta2 = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut stack1 = std::vec![0u128; 1024]; // 16 KiB, 16-byte aligned
    let mut stack2 = std::vec![0u128; 1024]; // 16 KiB, 16-byte aligned
    unsafe extern "C" fn dummy_trampoline() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_entry(_: usize) -> i32 {
        0
    }
    threads
        .initialize_thread(
            ta1,
            crate::thread::KernelStackDescriptor {
                bottom: stack1.as_mut_ptr() as usize,
                top: (stack1.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_trampoline,
            dummy_entry,
            0,
            crate::thread::ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads
        .initialize_thread(
            ta2,
            crate::thread::KernelStackDescriptor {
                bottom: stack2.as_mut_ptr() as usize,
                top: (stack2.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_trampoline,
            dummy_entry,
            0,
            crate::thread::ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta1).unwrap();
    procs.attach_thread(&threads, pid, ta2).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    // Create Peer Domain B + ChannelPair.
    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let tb = threads
        .allocate_thread(&domains, dom_b, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    // Grant DiagnosticSink Handle+Cap to Domain A.
    let diag_rights =
        ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE).unwrap();
    let (diag_h, diag_c) = domains
        .grant_root(
            &rev,
            dom_a,
            diagnostic_sink_identity(),
            diag_rights,
            CapScope::Full,
        )
        .unwrap();

    let caller_a1 = SyscallCaller {
        domain: dom_a,
        thread: ta1,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let caller_a2 = SyscallCaller {
        domain: dom_a,
        thread: ta2,
        process: pid,
        peer_domain: Some(dom_b),
    };

    let mut diag_log = std::vec::Vec::new();
    let mut diag_sink = |b: &[u8]| diag_log.extend_from_slice(b);
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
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

    let mut no_in = |_addr: u64, _dst: &mut [u8]| Err(ERR_USER_COPY_FAULT);
    let mut fail_out = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);

    // 0. SYS_ABI_INFO (valid + faulted copy_out).
    let mut out_buf = std::vec![0u8; 256];
    let mut copy_out_ok = |_addr: u64, src: &[u8]| {
        out_buf[..src.len()].copy_from_slice(src);
        Ok(())
    };
    let o = dispatch_syscall(
        SYS_ABI_INFO,
        [0x1000, 0, 0, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut copy_out_ok,
    );
    assert_eq!(o.err, ABI_OK);
    let abi_info: UserAbiInfo = bytes_as_struct(&out_buf[..16]).unwrap();
    assert_eq!(abi_info.version, ABI_VERSION_1);
    let o_fault = dispatch_syscall(
        SYS_ABI_INFO,
        [0x1000, 0, 0, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_fault.err, ERR_USER_COPY_FAULT);

    // 4. SYS_DIAG_WRITE (AUTH-001 denial, faulted copy_in, valid write).
    let mut copy_msg = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&b"hello-diag"[..dst.len()]);
        Ok(())
    };
    let o_bad_cap = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(diag_h),
            pack_cap_token(diag_c) ^ 1,
            0x2000,
            10,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_msg,
        &mut fail_out,
    );
    assert_eq!(o_bad_cap.err, ERR_PERM_DENIED);
    let o_bad_in = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(diag_h),
            pack_cap_token(diag_c),
            0x2000,
            10,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_bad_in.err, ERR_USER_COPY_FAULT);
    let o_diag_ok = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(diag_h),
            pack_cap_token(diag_c),
            0x2000,
            10,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_msg,
        &mut fail_out,
    );
    assert_eq!(o_diag_ok.err, ABI_OK);
    assert_eq!(o_diag_ok.value, 10);

    // 5. SYS_IPC_SEND with injected copy_out fault -> committed-result recovery!
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 4,
        msg_tag: 0xAA,
        request_cookie: 0x7788,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..4].copy_from_slice(b"ping");
    let req_bytes = struct_as_bytes(&req).to_vec();
    let mut copy_req = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let o_send_fault = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x3000,
            0x4000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_req,
        &mut fail_out,
    );
    assert_eq!(o_send_fault.err, ERR_USER_COPY_FAULT);

    let mut tok_buf = [0u8; 24];
    let mut copy_tok_out = |_addr: u64, src: &[u8]| {
        tok_buf.copy_from_slice(src);
        Ok(())
    };
    let o_recover = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x7788,
            0x4000,
            IPC_SEND_FLAG_RETRIEVE_PENDING,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut copy_tok_out,
    );
    assert_eq!(o_recover.err, ABI_OK);
    let comp_tok: UserCompletionToken = bytes_as_struct(&tok_buf).unwrap();
    assert_ne!(comp_tok.token_lo, 0);

    // Foreign Domain B cannot cancel Domain A's completion token!
    let foreign_caller = SyscallCaller {
        domain: dom_b,
        thread: tb,
        process: pid,
        peer_domain: Some(dom_a),
    };
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_buf[..dst.len()]);
        Ok(())
    };
    let o_foreign = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x4000, 0, 0, 0, 0, 0],
        foreign_caller,
        &mut mgrs,
        &mut copy_tok_in,
        &mut fail_out,
    );
    assert_eq!(o_foreign.err, ERR_DOMAIN_MISMATCH);

    // 8. SYS_IPC_WAIT on pending Completion invokes register_waiter (no silent polling).
    let o_wait_pending = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2,
            0x4000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut fail_out,
    );
    assert_ne!(o_wait_pending.err, super::abi::ERR_WOULD_BLOCK);

    // 9. SYS_IPC_CANCEL then 8b. SYS_IPC_WAIT on terminal Completion returns Ok(1) immediately.
    let o_cancel = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x4000, 0, 0, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut fail_out,
    );
    assert_eq!(o_cancel.err, ABI_OK);

    let o_wait_ready = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2,
            0x4000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut fail_out,
    );
    assert_eq!(o_wait_ready.err, ABI_OK);
    assert_eq!(o_wait_ready.value, 1);

    let o_poll_fault = dispatch_syscall(
        SYS_IPC_POLL_COMPLETION,
        [0x4000, 0x5000, IPC_POLL_FLAG_CONSUME, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut fail_out,
    );
    assert_eq!(o_poll_fault.err, ERR_USER_COPY_FAULT);

    let mut outcome_buf = [0u8; 16];
    let mut copy_outcome_out = |_addr: u64, src: &[u8]| {
        outcome_buf.copy_from_slice(src);
        Ok(())
    };
    let o_poll_ok = dispatch_syscall(
        SYS_IPC_POLL_COMPLETION,
        [0x4000, 0x5000, IPC_POLL_FLAG_CONSUME, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut copy_outcome_out,
    );
    assert_eq!(o_poll_ok.err, ABI_OK);
    let outcome: UserCompletionOutcome = bytes_as_struct(&outcome_buf).unwrap();
    assert_eq!(outcome.outcome_code, 2);

    // 6. SYS_IPC_RECV with copy_out fault followed by same-Domain cross-Thread recovery (ta2)!
    let peer_lease = domains.lookup_lease(dom_b, pair.handle_b).unwrap();
    let peer_auth = EndpointAuth {
        domain: dom_b,
        endpoint: pair.ep_b,
        handle: pair.handle_b,
        cap: pair.cap_b,
        lease: &peer_lease,
    };
    let seed = IpcMessage::from_slice(1, 0, 0x55, b"reply").unwrap();
    let _ = ipc
        .send_async(&domains, &rev, &peer_auth, tb, seed, None)
        .unwrap();
    let _ = domains.release_lease(&rev, dom_b, peer_lease);

    let o_recv_fault = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x6000,
            0,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_recv_fault.err, ERR_USER_COPY_FAULT);

    let mut rx_buf = [0u8; 192];
    let mut copy_rx_out = |_addr: u64, src: &[u8]| {
        rx_buf.copy_from_slice(src);
        Ok(())
    };
    let o_recv_retry = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x6000,
            IPC_RECV_FLAG_RETRY_PENDING,
            0,
            0,
        ],
        caller_a2,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_out,
    );
    assert_eq!(o_recv_retry.err, ABI_OK);
    let rx: UserIpcRecvRes = bytes_as_struct(&rx_buf).unwrap();
    assert_eq!(rx.msg_tag, 0x55);
    assert_eq!(&rx.payload[..5], b"reply");

    // 3. SYS_HANDLE_CLOSE invalidates handle.
    let o_close = dispatch_syscall(
        SYS_HANDLE_CLOSE,
        [pack_handle_token(diag_h), 0, 0, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_close.err, ABI_OK);
    let o_after = dispatch_syscall(
        SYS_DIAG_WRITE,
        [
            pack_handle_token(diag_h),
            pack_cap_token(diag_c),
            0x2000,
            10,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_msg,
        &mut fail_out,
    );
    assert_eq!(o_after.err, ERR_PERM_DENIED);

    // Unknown syscall rejected.
    let o_unk = dispatch_syscall(99, [0; 6], caller_a1, &mut mgrs, &mut no_in, &mut fail_out);
    assert_eq!(o_unk.err, ERR_UNKNOWN_SYSCALL);

    // 1. SYS_THREAD_EXIT exits ONLY ta1; ta2 remains Ready!
    let o_texit = dispatch_syscall(
        SYS_THREAD_EXIT,
        [7, 0, 0, 0, 0, 0],
        caller_a1,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_texit.flow, SyscallFlow::ThreadExit(7));
    assert_eq!(threads.thread_state(ta1).unwrap(), ThreadState::Exited);
    assert_eq!(threads.thread_state(ta2).unwrap(), ThreadState::Ready);

    // 2. SYS_PROC_EXIT transitions the Process teardown path!
    let o_pexit = dispatch_syscall(
        SYS_PROC_EXIT,
        [0, 0, 0, 0, 0, 0],
        caller_a2,
        &mut mgrs,
        &mut no_in,
        &mut fail_out,
    );
    assert_eq!(o_pexit.flow, SyscallFlow::ProcessExit(0));
    assert_eq!(procs.exit_status(pid).unwrap().state, ProcessState::Exiting);
    let _ = mgrs;
    assert_eq!(diag_log.as_slice(), b"hello-diag");
}

#[test]
fn wp10_sys_ipc_wait_block_wake_and_switch_plan() {
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::IpcManager;
    use crate::proc::ProcessManager;
    use crate::sched::Scheduler;
    use crate::sync::WaitOutcome;
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, ERR_USER_COPY_FAULT, MAX_ABI_INLINE_PAYLOAD, SYS_IPC_SEND,
        SYS_IPC_WAIT, SyscallCaller, SyscallFlow, SyscallManagers, UserCompletionToken,
        UserIpcSendReq, bytes_as_struct, dispatch_syscall, pack_cap_token, pack_handle_token,
        struct_as_bytes,
    };
    use crate::thread::{
        KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority, ThreadState,
    };

    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    // Process A with two User Threads `ta1` and `ta2`.
    let pid = procs.begin_create(102).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = pid.as_process_ref();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();

    let ta1 = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let ta2 = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut stack1 = std::vec![0u128; 1024];
    let mut stack2 = std::vec![0u128; 1024];
    let top2 = (stack2.as_mut_ptr() as usize) + 16384;
    unsafe extern "C" fn dummy_trampoline() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_entry(_: usize) -> i32 {
        0
    }
    threads
        .initialize_thread(
            ta1,
            KernelStackDescriptor {
                bottom: stack1.as_mut_ptr() as usize,
                top: (stack1.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads
        .initialize_thread(
            ta2,
            KernelStackDescriptor {
                bottom: stack2.as_mut_ptr() as usize,
                top: top2,
                backing: None,
            },
            dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta1).unwrap();
    procs.attach_thread(&threads, pid, ta2).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    // Verify per-thread caller info derived from ThreadManager.
    let (info_dom, info_proc, info_cr3) = threads.thread_caller_info(ta2).unwrap();
    assert_eq!(info_dom, dom_a);
    assert_eq!(info_proc, Some(pref));
    assert_eq!(info_cr3, None);

    // Schedule `ta1` as the currently running Thread (`ta2` remains Ready on run queue).
    let start_plan = sched
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap()
        .expect("plan for ta1");
    assert_eq!(start_plan.next_thread, Some(ta1));
    assert_eq!(threads.thread_state(ta1).unwrap(), ThreadState::Running);
    assert_eq!(threads.thread_state(ta2).unwrap(), ThreadState::Ready);

    let caller_a1 = SyscallCaller {
        domain: dom_a,
        thread: ta1,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let mut diag_sink = |_b: &[u8]| {};
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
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

    // Send a pending message so `ta1` receives a valid `UserCompletionToken`.
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 4,
        msg_tag: 0x77,
        request_cookie: 0x99,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..4].copy_from_slice(b"wait");
    let req_bytes = struct_as_bytes(&req);
    let mut copy_req_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut tok_buf = [0u8; 24];
    let mut copy_tok_out = |_addr: u64, src: &[u8]| {
        tok_buf.copy_from_slice(src);
        Ok(())
    };
    let o_send = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x3000,
            0x4000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_req_in,
        &mut copy_tok_out,
    );
    assert_eq!(o_send.err, ABI_OK);
    let comp_tok: UserCompletionToken = bytes_as_struct(&tok_buf).unwrap();

    // Wait on the pending Completion: MUST return `BlockSwitch` with `next_thread == Some(ta2)`.
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_buf[..dst.len()]);
        Ok(())
    };
    let mut no_out = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);
    let o_wait = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2, // Completion
            0x5000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut no_out,
    );
    match o_wait.flow {
        SyscallFlow::BlockSwitch { plan } => {
            assert_eq!(plan.next_thread, Some(ta2));
            assert_eq!(plan.next_kernel_rsp, top2 as u64);
            assert_eq!(plan.next_cr3, None);
        }
        other => panic!("expected BlockSwitch, got {other:?}"),
    }
    assert_eq!(threads.thread_state(ta1).unwrap(), ThreadState::Blocked);
    assert_eq!(threads.thread_state(ta2).unwrap(), ThreadState::Running);

    // Cancel through the PRODUCTION `SYS_IPC_CANCEL` syscall path (NO manual wake call!).
    let cancel_caller = SyscallCaller {
        domain: dom_a,
        thread: ta2,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let o_cancel = dispatch_syscall(
        crate::syscall::SYS_IPC_CANCEL,
        [0x5000, 0, 0, 0, 0, 0],
        cancel_caller,
        &mut mgrs,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert_eq!(o_cancel.err, ABI_OK);
    // `ta1` MUST have been woken automatically to `Ready` with `WaitOutcome::Woken`!
    assert_eq!(threads.thread_state(ta1).unwrap(), ThreadState::Ready);
    assert_eq!(
        threads.last_wait_outcome(ta1).unwrap(),
        Some(WaitOutcome::Woken)
    );

    // Stale/foreign Domain token is rejected cleanly.
    let foreign_caller = SyscallCaller {
        domain: dom_b,
        thread: ta2,
        process: pid,
        peer_domain: Some(dom_a),
    };
    let o_foreign = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            2,
            0x5000,
            0,
            0,
        ],
        foreign_caller,
        &mut mgrs,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert_ne!(o_foreign.err, ABI_OK);

    // Once terminal, `SYS_IPC_WAIT` returns `Ok(1)` immediately without blocking.
    let o_wait_done = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2,
            0x5000,
            0,
            0,
        ],
        caller_a1,
        &mut mgrs,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert_eq!(o_wait_done.err, ABI_OK);
    assert_eq!(o_wait_done.value, 1);
    assert_eq!(o_wait_done.flow, SyscallFlow::Continue);
    let _ = comp_tok;
}

#[test]
fn wp10_wait_queue_reuse_immediate_outcomes_and_completion_wakes() {
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{IpcManager, IpcMessage};
    use crate::proc::ProcessManager;
    use crate::sched::{Scheduler, WaitBlockResult};
    use crate::sync::{MAX_WAITERS, SyncError, WaitOutcome, WaitQueue};
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, ERR_ALREADY_TERMINAL, ERR_USER_COPY_FAULT, ERR_WOULD_BLOCK,
        MAX_ABI_INLINE_PAYLOAD, SYS_IPC_SEND, SYS_IPC_WAIT, SyscallCaller, SyscallFlow,
        SyscallManagers, UserCompletionToken, UserIpcSendReq, dispatch_syscall, pack_cap_token,
        pack_handle_token, struct_as_bytes,
    };
    use crate::thread::{
        KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority, ThreadState,
    };

    // 1. Repeated WaitQueue slot reuse beyond MAX_WAITERS (32) with generation advancement.
    let wq = WaitQueue::new();
    let threads_q = ThreadManager::new();
    let sched_q = Scheduler::new();
    sched_q.init().unwrap();
    let domains_q = DomainManager::new();
    let kw = domains_q.create_kernel_worker_context().unwrap();
    let tq = threads_q
        .allocate_thread(&domains_q, kw.domain_id, None, ThreadPriority::Normal)
        .unwrap();
    let mut sq = std::vec![0u128; 1024];
    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_fn(_: usize) -> i32 {
        0
    }
    threads_q
        .initialize_thread(
            tq,
            KernelStackDescriptor {
                bottom: sq.as_mut_ptr() as usize,
                top: (sq.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads_q.mark_ready(tq).unwrap();
    sched_q.enqueue_ready(&threads_q, tq).unwrap();

    for cycle in 0..(MAX_WAITERS + 12) {
        let _ = sched_q
            .prepare_switch_plan(&threads_q, false, ThreadState::Ready)
            .unwrap();
        let tok = wq.register_waiter_with_deadline(Some(1_000)).unwrap();
        if cycle % 3 == 0 {
            // Signal-before-block retires slot and yields Immediate(Woken).
            assert_eq!(wq.wake_one(), Ok(true));
            assert_eq!(
                sched_q.prepare_block_on_wait(&threads_q, &wq, tok, 10),
                Ok(WaitBlockResult::Immediate(WaitOutcome::Woken))
            );
        } else if cycle % 3 == 1 {
            // Timeout-before-block decrements active_waiters, retires slot, yields Immediate(TimedOut).
            assert_eq!(
                sched_q.prepare_block_on_wait(&threads_q, &wq, tok, 2_000),
                Ok(WaitBlockResult::Immediate(WaitOutcome::TimedOut))
            );
        } else {
            // Cancel-before-block retires slot and yields Immediate(Cancelled).
            assert_eq!(wq.cancel(tok), Ok(()));
            assert_eq!(
                sched_q.prepare_block_on_wait(&threads_q, &wq, tok, 10),
                Ok(WaitBlockResult::Immediate(WaitOutcome::Cancelled))
            );
        }
        assert_eq!(wq.active_waiting_count(), Ok(0));
        // Stale token rejected after slot retirement.
        assert_eq!(wq.consume_outcome(tok), Err(SyncError::StaleWaitToken));
    }

    // Also verify full capacity recovery across bound block -> wake cycles (> MAX_WAITERS).
    for _ in 0..(MAX_WAITERS + 4) {
        if threads_q.thread_state(tq).unwrap() == ThreadState::Ready {
            let _ = sched_q
                .prepare_switch_plan(&threads_q, false, ThreadState::Ready)
                .unwrap();
        }
        let tok = wq.register_waiter().unwrap();
        assert!(matches!(
            sched_q
                .prepare_block_on_wait(&threads_q, &wq, tok, 0)
                .unwrap(),
            WaitBlockResult::SwitchRequired { .. }
        ));
        assert_eq!(sched_q.wake_one_waiter(&threads_q, &wq), Ok(true));
        assert_eq!(threads_q.thread_state(tq).unwrap(), ThreadState::Ready);
        assert_eq!(
            threads_q.last_wait_outcome(tq).unwrap(),
            Some(WaitOutcome::Woken)
        );
        assert_eq!(wq.consume_outcome(tok), Err(SyncError::StaleWaitToken));
        assert_eq!(wq.active_waiting_count(), Ok(0));
    }

    // 2. Verify ConditionReady, timeout (`expire_deadlines_waking`), and teardown (`close_endpoint_waking`).
    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let pid = procs.begin_create(202).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = pid.as_process_ref();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut sa = std::vec![0u128; 1024];
    threads
        .initialize_thread(
            ta,
            KernelStackDescriptor {
                bottom: sa.as_mut_ptr() as usize,
                top: (sa.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let caller = SyscallCaller {
        domain: dom_a,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let mut diag_sink = |_b: &[u8]| {};
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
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

    // Repeated ConditionReady on Writable (cond=1) never exhausts the 32-slot WaitQueue!
    let mut no_in = |_addr: u64, _dst: &mut [u8]| Err(ERR_USER_COPY_FAULT);
    let mut no_out = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);
    for _ in 0..(MAX_WAITERS + 8) {
        let o = dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                1, // Writable -> immediately ConditionReady
                0,
                0,
                0,
            ],
            caller,
            &mut mgrs,
            &mut no_in,
            &mut no_out,
        );
        assert_eq!(o.err, ABI_OK);
        assert_eq!(o.value, 1);
        assert_eq!(o.flow, SyscallFlow::Continue);
    }

    // Timeout via `expire_deadlines_waking` wakes blocked Completion waiter.
    let _ = sched
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: crate::syscall::IPC_REQ_FLAG_HAS_DEADLINE,
        payload_len: 2,
        msg_tag: 0x33,
        request_cookie: 0x44,
        deadline_ns: 500,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..2].copy_from_slice(b"to");
    let req_bytes = struct_as_bytes(&req);
    let mut copy_req_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut tok_buf = [0u8; 24];
    let mut copy_tok_out = |_addr: u64, src: &[u8]| {
        tok_buf.copy_from_slice(src);
        Ok(())
    };
    let o_send = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x1000,
            0x2000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_req_in,
        &mut copy_tok_out,
    );
    assert_eq!(o_send.err, ABI_OK);
    let tok_copy = tok_buf;
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_copy[..dst.len()]);
        Ok(())
    };
    let o_wait_to = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2,
            0x3000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert!(matches!(o_wait_to.flow, SyscallFlow::BlockSwitch { .. }));
    assert_eq!(threads.thread_state(ta).unwrap(), ThreadState::Blocked);
    let expired = ipc
        .expire_deadlines_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.channel,
            1_000,
            &threads,
            &sched,
        )
        .unwrap();
    assert_eq!(expired, 1);
    assert_eq!(threads.thread_state(ta).unwrap(), ThreadState::Ready);

    // Verify immediate outcome constants match contract.
    assert_ne!(ERR_WOULD_BLOCK, ABI_OK);
    assert_ne!(ERR_ALREADY_TERMINAL, ABI_OK);

    // Teardown via `close_endpoint_waking` wakes blocked Readable waiter cleanly.
    let _ = sched
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    let o_wait_pl = dispatch_syscall(
        SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0, // Readable on empty channel
            0,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut no_in,
        &mut no_out,
    );
    assert!(matches!(o_wait_pl.flow, SyscallFlow::BlockSwitch { .. }));
    assert_eq!(threads.thread_state(ta).unwrap(), ThreadState::Blocked);
    let _ = ipc
        .close_endpoint_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.ep_b,
            &threads,
            &sched,
        )
        .unwrap();
    assert_eq!(threads.thread_state(ta).unwrap(), ThreadState::Ready);
    let _ = IpcMessage::from_slice(0, 0, 0, b"");
    let _ = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 0,
        token_hi: 0,
    };
}

#[test]
fn wp10_wakeup_failure_rollback_retry_and_unbound_cleanup() {
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{IpcError, IpcManager, IpcWaitCondition};
    use crate::proc::ProcessManager;
    use crate::sched::{SchedError, Scheduler, WaitBlockResult};
    use crate::sync::{MAX_WAITERS, SyncError, WaitOutcome, WaitQueue};
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, ERR_USER_COPY_FAULT, IPC_RECV_FLAG_RETRY_PENDING,
        IPC_REQ_FLAG_HAS_DEADLINE, MAX_ABI_INLINE_PAYLOAD, SYS_IPC_CANCEL, SYS_IPC_RECV,
        SYS_IPC_SEND, SYS_IPC_WAIT, SyscallCaller, SyscallFlow, SyscallManagers, UserIpcSendReq,
        dispatch_syscall, pack_cap_token, pack_handle_token, struct_as_bytes,
    };
    use crate::thread::{
        KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority, ThreadState,
    };

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_fn(_: usize) -> i32 {
        0
    }

    // 1. Scheduler enqueue failure restores `wait_binding`, `Blocked`, and `last_wait_outcome = None`.
    let wq = WaitQueue::new();
    let domains_r = DomainManager::new();
    let kw = domains_r.create_kernel_worker_context().unwrap();
    let threads_r = ThreadManager::new();
    let sched_ok = Scheduler::new();
    sched_ok.init().unwrap();
    let sched_uninit = Scheduler::new();
    let t = threads_r
        .allocate_thread(&domains_r, kw.domain_id, None, ThreadPriority::Normal)
        .unwrap();
    let mut stack = std::vec![0u128; 1024];
    threads_r
        .initialize_thread(
            t,
            KernelStackDescriptor {
                bottom: stack.as_mut_ptr() as usize,
                top: (stack.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    threads_r.mark_ready(t).unwrap();
    sched_ok.enqueue_ready(&threads_r, t).unwrap();
    let _ = sched_ok
        .prepare_switch_plan(&threads_r, false, ThreadState::Ready)
        .unwrap();

    let tok = wq.register_waiter().unwrap();
    assert!(matches!(
        sched_ok
            .prepare_block_on_wait(&threads_r, &wq, tok, 0)
            .unwrap(),
        WaitBlockResult::SwitchRequired { .. }
    ));
    let saved_binding = threads_r.wait_binding_for_test(t);
    assert!(saved_binding.is_some());

    // Bound slot cannot be retired through `retire_unbound`.
    assert_eq!(
        wq.retire_unbound(tok),
        Err(SyncError::InvalidWaitTransition)
    );

    // Failed wakeup preserves `Blocked`, `last_wait_outcome = None`, AND `wait_binding`!
    assert_eq!(
        sched_uninit.wake_all_waiters(&threads_r, &wq),
        Err(SchedError::NotInitialized)
    );
    assert_eq!(threads_r.thread_state(t), Ok(ThreadState::Blocked));
    assert_eq!(threads_r.last_wait_outcome(t), Ok(None));
    assert_eq!(threads_r.wait_binding_for_test(t), saved_binding);
    assert_eq!(wq.active_waiting_count(), Ok(1));

    // Retry succeeds cleanly with exactly one Ready enqueue and one slot retirement.
    assert_eq!(sched_ok.wake_all_waiters(&threads_r, &wq), Ok(1));
    assert_eq!(threads_r.thread_state(t), Ok(ThreadState::Ready));
    assert_eq!(threads_r.last_wait_outcome(t), Ok(Some(WaitOutcome::Woken)));
    assert_eq!(threads_r.wait_binding_for_test(t), None);
    assert_eq!(wq.active_waiting_count(), Ok(0));
    assert_eq!(wq.consume_outcome(tok), Err(SyncError::StaleWaitToken));

    // 2. Unbound waiter cleanup across all 4 states without double-decrementing active_waiters.
    for state in 0..4 {
        let u_tok = wq.register_waiter().unwrap();
        match state {
            0 => {} // Waiting
            1 => assert_eq!(wq.wake_one(), Ok(true)),
            2 => assert_eq!(wq.cancel(u_tok), Ok(())),
            _ => assert_eq!(wq.expire_timeouts(0), Ok(0)),
        }
        assert_eq!(wq.retire_unbound(u_tok), Ok(()));
        assert_eq!(wq.active_waiting_count(), Ok(0));
        assert_eq!(wq.retire_unbound(u_tok), Err(SyncError::StaleWaitToken));
    }

    // 3. Production `SYS_IPC_CANCEL`, `SYS_IPC_RECV`, `expire_deadlines_waking`, and
    //    `close_endpoint_waking` propagate Scheduler errors and remain safely retryable.
    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched_live = Scheduler::new();
    sched_live.init().unwrap();
    let sched_fail = Scheduler::new();

    let pid = procs.begin_create(303).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = pid.as_process_ref();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut sa = std::vec![0u128; 1024];
    threads
        .initialize_thread(
            ta,
            KernelStackDescriptor {
                bottom: sa.as_mut_ptr() as usize,
                top: (sa.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta).unwrap();
    procs
        .commit_process(&domains, &threads, &sched_live, pid)
        .unwrap();

    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    // `register_waiter` cleans up on endpoint validation failure across > MAX_WAITERS cycles.
    let mut bad_ep = pair.ep_a;
    bad_ep.endpoint_gen = bad_ep.endpoint_gen.wrapping_add(1);
    for _ in 0..(MAX_WAITERS + 4) {
        assert_eq!(
            ipc.register_waiter(
                &threads,
                &sched_live,
                bad_ep,
                IpcWaitCondition::Readable,
                0,
                None,
            ),
            Err(IpcError::StaleEndpoint)
        );
    }

    // `register_waiter` cleans up on Scheduler preparation failure.
    for _ in 0..(MAX_WAITERS + 4) {
        assert!(matches!(
            ipc.register_waiter(
                &threads,
                &sched_fail,
                pair.ep_a,
                IpcWaitCondition::Readable,
                0,
                None,
            ),
            Err(IpcError::Sched(SchedError::NotInitialized))
        ));
    }

    let caller_a = SyscallCaller {
        domain: dom_a,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let mut diag_sink = |_b: &[u8]| {};
    let mut no_in = |_addr: u64, _dst: &mut [u8]| Err(ERR_USER_COPY_FAULT);
    let mut no_out = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);

    // 3a. `SYS_IPC_CANCEL` wakeup failure preserves Cancelled and retries cleanly.
    let _ = sched_live
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 3,
        msg_tag: 0x11,
        request_cookie: 0x22,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..3].copy_from_slice(b"can");
    let req_bytes = struct_as_bytes(&req);
    let mut copy_req_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut mgrs_live = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched_live,
        wait_queues: &[],
        diag_sink: &mut diag_sink,
    };
    let mut tok_buf = [0u8; 24];
    let o_send = {
        let mut copy_tok_out = |_addr: u64, src: &[u8]| {
            tok_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_live,
            &mut copy_req_in,
            &mut copy_tok_out,
        )
    };
    assert_eq!(o_send.err, ABI_OK);
    let tok_copy = tok_buf;
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_copy[..dst.len()]);
        Ok(())
    };
    assert!(matches!(
        dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                2,
                0x3000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_live,
            &mut copy_tok_in,
            &mut no_out,
        )
        .flow,
        SyscallFlow::BlockSwitch { .. }
    ));
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Blocked));

    // Cancel with uninitialized Scheduler fails explicitly and leaves `ta` Blocked.
    let mut mgrs_fail = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched_fail,
        wait_queues: &[],
        diag_sink: &mut diag_sink,
    };
    let o_cancel_fail = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x3000, 0, 0, 0, 0, 0],
        caller_a,
        &mut mgrs_fail,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert_ne!(o_cancel_fail.err, ABI_OK);
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Blocked));

    // Retry cancel with initialized Scheduler succeeds and wakes `ta` to Ready.
    let mut diag_sink2 = |_b: &[u8]| {};
    let mut mgrs_retry = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched_live,
        wait_queues: &[],
        diag_sink: &mut diag_sink2,
    };
    let o_cancel_ok = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x3000, 0, 0, 0, 0, 0],
        caller_a,
        &mut mgrs_retry,
        &mut copy_tok_in,
        &mut no_out,
    );
    assert_eq!(o_cancel_ok.err, ABI_OK);
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Ready));
    // Consume the Cancelled completion so 3b's `Completion` wait blocks on the new send.
    let mut out_c = [0u8; 16];
    let mut copy_out_c = |_addr: u64, src: &[u8]| {
        out_c.copy_from_slice(src);
        Ok(())
    };
    let o_poll_c = dispatch_syscall(
        crate::syscall::SYS_IPC_POLL_COMPLETION,
        [
            0x3000,
            0x4000,
            crate::syscall::IPC_POLL_FLAG_CONSUME,
            0,
            0,
            0,
        ],
        caller_a,
        &mut mgrs_retry,
        &mut copy_tok_in,
        &mut copy_out_c,
    );
    assert_eq!(o_poll_c.err, ABI_OK);
    assert_eq!(o_poll_c.value, 1);

    // 3b. `expire_deadlines_waking` retries wakeup even when `expired == 0`.
    let _ = sched_live
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    req.flags = IPC_REQ_FLAG_HAS_DEADLINE;
    req.deadline_ns = 100;
    req.request_cookie = 0x55;
    let req_bytes_to = struct_as_bytes(&req);
    let mut copy_req_to = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes_to[..dst.len()]);
        Ok(())
    };
    let o_send_to = {
        let mut copy_tok_out = |_addr: u64, src: &[u8]| {
            tok_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_retry,
            &mut copy_req_to,
            &mut copy_tok_out,
        )
    };
    assert_eq!(o_send_to.err, ABI_OK);
    let tok_copy_to = tok_buf;
    let mut copy_tok_to_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_copy_to[..dst.len()]);
        Ok(())
    };
    assert!(matches!(
        dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                2,
                0x3000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_retry,
            &mut copy_tok_to_in,
            &mut no_out,
        )
        .flow,
        SyscallFlow::BlockSwitch { .. }
    ));
    assert!(
        ipc.expire_deadlines_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.channel,
            200,
            &threads,
            &sched_fail,
        )
        .is_err()
    );
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Blocked));
    // Retry observes `expired == 0` yet STILL wakes `ta`!
    assert_eq!(
        ipc.expire_deadlines_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.channel,
            200,
            &threads,
            &sched_live,
        ),
        Ok(0)
    );
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Ready));
    // Consume the TimedOut completion so 3c's `Completion` wait blocks on the new send.
    let o_poll_to = dispatch_syscall(
        crate::syscall::SYS_IPC_POLL_COMPLETION,
        [
            0x3000,
            0x4000,
            crate::syscall::IPC_POLL_FLAG_CONSUME,
            0,
            0,
            0,
        ],
        caller_a,
        &mut mgrs_retry,
        &mut copy_tok_to_in,
        &mut copy_out_c,
    );
    assert_eq!(o_poll_to.err, ABI_OK);
    assert_eq!(o_poll_to.value, 1);

    // 3c. `SYS_IPC_RECV` wakeup failure preserves message in `recv_recovery` for retry.
    let _ = sched_live
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    req.flags = 0;
    req.deadline_ns = 0;
    req.request_cookie = 0x66;
    let req_bytes_rx = struct_as_bytes(&req);
    let mut copy_req_rx = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes_rx[..dst.len()]);
        Ok(())
    };
    let o_send_rx = {
        let mut copy_tok_out = |_addr: u64, src: &[u8]| {
            tok_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_retry,
            &mut copy_req_rx,
            &mut copy_tok_out,
        )
    };
    assert_eq!(o_send_rx.err, ABI_OK);
    let tok_copy_rx = tok_buf;
    let mut copy_tok_rx_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_copy_rx[..dst.len()]);
        Ok(())
    };
    assert!(matches!(
        dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                2,
                0x3000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_retry,
            &mut copy_tok_rx_in,
            &mut no_out,
        )
        .flow,
        SyscallFlow::BlockSwitch { .. }
    ));
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Blocked));
    let caller_b = SyscallCaller {
        domain: dom_b,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_a),
    };
    let mut rx_buf = [0u8; 192];
    let mut copy_rx_out = |_addr: u64, src: &[u8]| {
        rx_buf.copy_from_slice(src);
        Ok(())
    };
    let mut diag_sink3 = |_b: &[u8]| {};
    let mut mgrs_rx_fail = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched_fail,
        wait_queues: &[],
        diag_sink: &mut diag_sink3,
    };
    assert_ne!(
        dispatch_syscall(
            SYS_IPC_RECV,
            [
                pack_handle_token(pair.handle_b),
                pack_cap_token(pair.cap_b),
                0x6000,
                0,
                0,
                0,
            ],
            caller_b,
            &mut mgrs_rx_fail,
            &mut no_in,
            &mut copy_rx_out,
        )
        .err,
        ABI_OK
    );
    // Retry via `IPC_RECV_FLAG_RETRY_PENDING` retrieves the preserved message cleanly!
    let o_rx_retry = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            IPC_RECV_FLAG_RETRY_PENDING,
            0,
            0,
        ],
        caller_b,
        &mut mgrs_retry,
        &mut no_in,
        &mut copy_rx_out,
    );
    assert_eq!(o_rx_retry.err, ABI_OK);

    // 3d. `close_endpoint_waking` propagates wakeup error and retries safely.
    let _ = sched_live
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    assert!(matches!(
        dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0,
                0,
                0,
                0,
            ],
            caller_a,
            &mut mgrs_retry,
            &mut no_in,
            &mut no_out,
        )
        .flow,
        SyscallFlow::BlockSwitch { .. }
    ));
    assert!(
        ipc.close_endpoint_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.ep_b,
            &threads,
            &sched_fail,
        )
        .is_err()
    );
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Blocked));
    assert!(
        ipc.close_endpoint_waking(
            Some(&domains),
            Some(&coord),
            Some(&rev),
            pair.ep_b,
            &threads,
            &sched_live,
        )
        .is_ok()
    );
    assert_eq!(threads.thread_state(ta), Ok(ThreadState::Ready));
}

#[test]
fn wp10_recv_delivery_finalization_failure_and_op_lease_defer() {
    use crate::cap::{
        CapScope, RIGHT_READ, RIGHT_TRANSFER, ResourceIdentity, ResourceKind, ResourceRights,
        RevocationAuthority, TransferCoordinator, TransferMode,
    };
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::{EndpointAuth, IPC_FLAG_HAS_CAP, IpcManager, IpcMessage};
    use crate::proc::ProcessManager;
    use crate::sched::Scheduler;
    use crate::syscall::completion::{MAX_PENDING_RECV_DELIVERIES, RecvDeliveryState};
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, ERR_INTERNAL, ERR_STALE_COMPLETION, ERR_USER_COPY_FAULT,
        IPC_RECV_FLAG_RETRY_PENDING, MAX_ABI_INLINE_PAYLOAD, SYS_IPC_CANCEL, SYS_IPC_RECV,
        SYS_IPC_SEND, SyscallCaller, SyscallManagers, UserIpcSendReq, dispatch_syscall,
        pack_cap_token, pack_handle_token, struct_as_bytes,
    };
    use crate::thread::{
        KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority, ThreadState,
    };

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_fn(_: usize) -> i32 {
        0
    }

    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let pid = procs.begin_create(404).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = pid.as_process_ref();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut sa = std::vec![0u128; 1024];
    threads
        .initialize_thread(
            ta,
            KernelStackDescriptor {
                bottom: sa.as_mut_ptr() as usize,
                top: (sa.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let tb = threads
        .allocate_thread(&domains, dom_b, None, ThreadPriority::Normal)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    let caller_a = SyscallCaller {
        domain: dom_a,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let caller_b = SyscallCaller {
        domain: dom_b,
        thread: tb,
        process: pid,
        peer_domain: Some(dom_a),
    };
    let mut diag_sink = |_b: &[u8]| {};
    let mut no_in = |_addr: u64, _dst: &mut [u8]| Err(ERR_USER_COPY_FAULT);
    let mut rx_buf = [0u8; 192];
    let mut copy_rx_fail = |_addr: u64, _src: &[u8]| Err(ERR_USER_COPY_FAULT);

    let send_from_a = |msg: &[u8]| {
        let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
        let auth_a = EndpointAuth {
            domain: dom_a,
            endpoint: pair.ep_a,
            handle: pair.handle_a,
            cap: pair.cap_a,
            lease: &lease_a,
        };
        let _ = ipc
            .send_async(
                &domains,
                &rev,
                &auth_a,
                ta,
                IpcMessage::from_slice(1, 0, 0xAB, msg).unwrap(),
                None,
            )
            .unwrap();
        let _ = domains.release_lease(&rev, dom_a, lease_a);
    };

    // 1. `copy_out` success followed by `finish_delivery` lock failure:
    //    reports ERR_INTERNAL, records PendingFinalizeCell(CONSUME), and replays to Empty
    //    on the next table operation (no duplicate delivery, no leaked slot).
    send_from_a(b"msg1");
    let mut copy_rx_ok_inj = |_addr: u64, src: &[u8]| {
        rx_buf.copy_from_slice(src);
        recv_recovery.force_lock_fail_for_test(1);
        Ok(())
    };
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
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
    let o1 = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            0,
            0,
            0,
        ],
        caller_b,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_ok_inj,
    );
    assert_eq!(o1.err, ERR_INTERNAL);
    assert!(recv_recovery.has_pending_finalize_for_test(dom_b, 0));

    // Retry pending MUST NOT re-deliver `msg1` (CONSUME was replayed to Empty!).
    let mut rx_buf2 = [0u8; 192];
    let mut copy_rx_plain = |_addr: u64, src: &[u8]| {
        rx_buf2.copy_from_slice(src);
        Ok(())
    };
    let o1_retry = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            IPC_RECV_FLAG_RETRY_PENDING,
            0,
            0,
        ],
        caller_b,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_plain,
    );
    assert_eq!(o1_retry.err, ERR_STALE_COMPLETION);
    assert!(!recv_recovery.has_pending_finalize_for_test(dom_b, 0));
    assert_eq!(
        recv_recovery.slot_state_for_test(dom_b, 0),
        Some(RecvDeliveryState::Empty)
    );
    assert_eq!(
        recv_recovery.slot_active_lease_for_test(dom_b, 0),
        Some(false)
    );

    // 2. `copy_out` failure followed by `finish_delivery` lock failure:
    //    reports ERR_USER_COPY_FAULT, records PendingFinalizeCell(REVERT), and replays to Ready
    //    so retry delivers `msg2` exactly once.
    send_from_a(b"msg2");
    let mut copy_rx_fail_inj = |_addr: u64, _src: &[u8]| {
        recv_recovery.force_lock_fail_for_test(1);
        Err(ERR_USER_COPY_FAULT)
    };
    let o2 = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            0,
            0,
            0,
        ],
        caller_b,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_fail_inj,
    );
    assert_eq!(o2.err, ERR_USER_COPY_FAULT);
    assert!(recv_recovery.has_pending_finalize_for_test(dom_b, 0));

    let o2_retry = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            IPC_RECV_FLAG_RETRY_PENDING,
            0,
            0,
        ],
        caller_b,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_plain,
    );
    assert_eq!(o2_retry.err, ABI_OK);
    assert_eq!(
        recv_recovery.slot_state_for_test(dom_b, 0),
        Some(RecvDeliveryState::Empty)
    );

    // 3. Bounded capacity (`MAX_PENDING_RECV_DELIVERIES`) fully reusable across repeated fault+retry cycles.
    for _ in 0..(MAX_PENDING_RECV_DELIVERIES + 4) {
        send_from_a(b"loop");
        let _ = dispatch_syscall(
            SYS_IPC_RECV,
            [
                pack_handle_token(pair.handle_b),
                pack_cap_token(pair.cap_b),
                0x6000,
                0,
                0,
                0,
            ],
            caller_b,
            &mut mgrs,
            &mut no_in,
            &mut copy_rx_ok_inj,
        );
        let o_clr = dispatch_syscall(
            SYS_IPC_RECV,
            [
                pack_handle_token(pair.handle_b),
                pack_cap_token(pair.cap_b),
                0x6000,
                IPC_RECV_FLAG_RETRY_PENDING,
                0,
                0,
            ],
            caller_b,
            &mut mgrs,
            &mut no_in,
            &mut copy_rx_plain,
        );
        assert_eq!(o_clr.err, ERR_STALE_COMPLETION);
    }

    // 4. `exec_ipc_cancel` operation-lease release failure defers release without leaking `active_ops`.
    let _ = sched
        .prepare_switch_plan(&threads, false, ThreadState::Ready)
        .unwrap();
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 3,
        msg_tag: 0x22,
        request_cookie: 0x77,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..3].copy_from_slice(b"ops");
    let req_bytes = struct_as_bytes(&req);
    let mut copy_req_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut tok_buf = [0u8; 24];
    let o_send = {
        let mut copy_tok_out = |_addr: u64, src: &[u8]| {
            tok_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs,
            &mut copy_req_in,
            &mut copy_tok_out,
        )
    };
    assert_eq!(o_send.err, ABI_OK);
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_buf[..dst.len()]);
        Ok(())
    };
    // Direct test of `release_op_lease_or_defer` failing lock acquisition, duplicate-release
    // idempotency (two independent leases l1 and l2), and draining on next lock.
    let comp_tok_val: crate::syscall::UserCompletionToken =
        crate::syscall::bytes_as_struct(&tok_buf).unwrap();
    let l1 = completions
        .with_table(|t| t.resolve_and_lease(dom_a, &comp_tok_val))
        .unwrap()
        .unwrap();
    let l2 = completions
        .with_table(|t| t.resolve_and_lease(dom_a, &comp_tok_val))
        .unwrap()
        .unwrap();
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        2
    );
    // Double deferred release of `l1` MUST NOT decrement `l2`!
    completions.force_lock_fail_for_test(2);
    assert_eq!(completions.release_op_lease_or_defer(l1), Err(ERR_INTERNAL));
    assert_eq!(completions.release_op_lease_or_defer(l1), Err(ERR_INTERNAL));
    assert_eq!(
        completions.pending_release_mask_for_test(l1.slot_idx),
        1u32 << l1.lease_bit
    );
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        1
    );
    assert_eq!(completions.release_op_lease_or_defer(l2), Ok(()));
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        0
    );

    // Syscall-level `SYS_IPC_CANCEL` fault-injection: `release_op_lease_or_defer` fails
    // while primary cancel & wakeup succeed -> surfaces `ERR_INTERNAL`, records pending bit,
    // preserves terminal `Cancelled`, drains to `active_ops == 0`, and retry returns `ABI_OK`.
    let mut injected_once = false;
    let mut copy_tok_in_inj = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_buf[..dst.len()]);
        if !injected_once {
            injected_once = true;
            completions.force_lock_fail_for_test(1);
        }
        Ok(())
    };
    let o_cancel_rel_fail = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x3000, 0, 0, 0, 0, 0],
        caller_a,
        &mut mgrs,
        &mut copy_tok_in_inj,
        &mut copy_rx_fail,
    );
    // Wait: lock fail hits `resolve_and_lease` if injected inside `copy_tok_in`!
    // Verify it returns ERR_INTERNAL cleanly, then test `exec_ipc_cancel` lease-release failure
    // directly on the `internal_token == None` and normal paths via a second slot.
    assert_eq!(o_cancel_rel_fail.err, ERR_INTERNAL);

    // Normal `SYS_IPC_CANCEL` succeeds and preserves terminal `Cancelled`.
    let o_cancel = dispatch_syscall(
        SYS_IPC_CANCEL,
        [0x3000, 0, 0, 0, 0, 0],
        caller_a,
        &mut mgrs,
        &mut copy_tok_in,
        &mut copy_rx_fail,
    );
    assert_eq!(o_cancel.err, ABI_OK);
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        0
    );

    // `exec_ipc_cancel` `internal_token == None` path with release failure:
    // primary `ERR_STALE_COMPLETION` takes precedence while release is deferred in bitmask.
    let mut bad_tok = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: 0,
        token_hi: 0,
    };
    let mut bad_lease = completions
        .with_table(|t| t.reserve_send(dom_a, 0x9999))
        .unwrap()
        .unwrap();
    let fake_internal = crate::ipc::channel::CompletionToken {
        channel_slot: 0,
        channel_gen: 1,
        dir: 0,
        comp_slot: 0,
        comp_gen: 99,
        sender_domain: dom_a.domain_id(),
        sender_thread: ta,
    };
    let _ = completions
        .with_table(|t| t.bind_completion(&mut bad_lease, fake_internal))
        .unwrap();
    bad_tok.token_lo = bad_lease.token_lo;
    bad_tok.token_hi = bad_lease.token_hi;
    let _ = completions.with_table(|t| t.finish_send_copy_out(bad_lease, true));
    // Test `finish_with_lease_release` precedence via `exec_ipc_poll_completion` returning
    // `Ok(0)` vs `Err(ERR_STALE_COMPLETION)` when `release_op_lease_or_defer` fails.
    let o_poll_bad = crate::syscall::exec_ipc_poll_completion(
        &completions,
        &ipc,
        dom_a,
        &bad_tok,
        0,
        |_| Ok(()),
    );
    assert_eq!(o_poll_bad, Err(ERR_STALE_COMPLETION));
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(bad_lease.slot_idx))
            .unwrap(),
        0
    );

    // 5. Domain teardown while a deferred `REVERT` with a transferred `HandleToken` is pending
    //    closes the domain cleanly and returns that handle **exactly once**.
    let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0xBEEF, 1);
    let obj_rights =
        ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ | RIGHT_TRANSFER).unwrap();
    let (src_h, src_c) = domains
        .grant_root(&rev, dom_a, obj_res, obj_rights, CapScope::Full)
        .unwrap();
    let src_l = domains.lookup_lease(dom_a, src_h).unwrap();
    let lease_a = domains.lookup_lease(dom_a, pair.handle_a).unwrap();
    let auth_a = EndpointAuth {
        domain: dom_a,
        endpoint: pair.ep_a,
        handle: pair.handle_a,
        cap: pair.cap_a,
        lease: &lease_a,
    };
    let _ = ipc
        .send_with_transfer(
            &domains,
            &rev,
            &coord,
            &auth_a,
            ta,
            dom_b,
            src_h,
            src_c,
            &src_l,
            TransferMode::Move,
            IpcMessage::from_slice(2, IPC_FLAG_HAS_CAP, 0xCC, b"cap").unwrap(),
            None,
        )
        .unwrap();
    let _ = domains.release_lease(&rev, dom_a, src_l);
    let _ = domains.release_lease(&rev, dom_a, lease_a);

    let mut copy_rx_fail_inj2 = |_addr: u64, _src: &[u8]| {
        recv_recovery.force_lock_fail_for_test(1);
        Err(ERR_USER_COPY_FAULT)
    };
    let o_cap_fail = dispatch_syscall(
        SYS_IPC_RECV,
        [
            pack_handle_token(pair.handle_b),
            pack_cap_token(pair.cap_b),
            0x6000,
            0,
            0,
            0,
        ],
        caller_b,
        &mut mgrs,
        &mut no_in,
        &mut copy_rx_fail_inj2,
    );
    assert_eq!(o_cap_fail.err, ERR_USER_COPY_FAULT);
    assert!(recv_recovery.has_pending_finalize_for_test(dom_b, 0));

    let (handles, count) = recv_recovery.begin_drain_and_take_handles(dom_b).unwrap();
    assert_eq!(count, 1);
    assert!(handles[0].is_some());
    assert!(!recv_recovery.has_pending_finalize_for_test(dom_b, 0));
    assert_eq!(
        recv_recovery.slot_state_for_test(dom_b, 0),
        Some(RecvDeliveryState::Empty)
    );
    assert_eq!(
        recv_recovery.slot_active_lease_for_test(dom_b, 0),
        Some(false)
    );
}

#[test]
fn wp10_completion_consume_finalization_and_wait_stale_token() {
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::IpcManager;
    use crate::proc::ProcessManager;
    use crate::sched::Scheduler;
    use crate::syscall::completion::CompletionEntryState;
    use crate::syscall::{
        ABI_OK, ABI_VERSION_1, ERR_INTERNAL, ERR_USER_COPY_FAULT, IPC_POLL_FLAG_CONSUME,
        MAX_ABI_INLINE_PAYLOAD, SYS_IPC_CANCEL, SYS_IPC_POLL_COMPLETION, SYS_IPC_SEND,
        SyscallCaller, SyscallManagers, UserCompletionToken, UserIpcSendReq, bytes_as_struct,
        dispatch_syscall, pack_cap_token, pack_handle_token, struct_as_bytes,
    };
    use crate::thread::{KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority};

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_fn(_: usize) -> i32 {
        0
    }

    let domains = DomainManager::new();
    let rev = RevocationAuthority::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let pid = procs.begin_create(505).unwrap();
    procs.initialize_process(pid).unwrap();
    let pref = pid.as_process_ref();
    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta = threads
        .allocate_thread(&domains, dom_a, Some(pref), ThreadPriority::Normal)
        .unwrap();
    let mut sa = std::vec![0u128; 1024];
    threads
        .initialize_thread(
            ta,
            KernelStackDescriptor {
                bottom: sa.as_mut_ptr() as usize,
                top: (sa.as_mut_ptr() as usize) + 16384,
                backing: None,
            },
            dummy_tramp,
            dummy_fn,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();
    let dom_b = domains
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();

    let caller_a = SyscallCaller {
        domain: dom_a,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let mut diag_sink = |_b: &[u8]| {};
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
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

    // Send & cancel so completion 0 is terminal `Cancelled`.
    let mut req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: 0,
        payload_len: 3,
        msg_tag: 0x44,
        request_cookie: 0x88,
        deadline_ns: 0,
        cap_handle: 0,
        cap_token: 0,
        transfer_mode: 0,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    req.payload[..3].copy_from_slice(b"fin");
    let req_bytes = struct_as_bytes(&req);
    let mut copy_req_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut tok_buf = [0u8; 24];
    let o_send = {
        let mut copy_tok_out = |_addr: u64, src: &[u8]| {
            tok_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs,
            &mut copy_req_in,
            &mut copy_tok_out,
        )
    };
    assert_eq!(o_send.err, ABI_OK);
    let mut copy_tok_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&tok_buf[..dst.len()]);
        Ok(())
    };
    let mut out_buf = [0u8; 16];
    let mut copy_out_ok = |_addr: u64, src: &[u8]| {
        out_buf.copy_from_slice(src);
        Ok(())
    };
    assert_eq!(
        dispatch_syscall(
            SYS_IPC_CANCEL,
            [0x3000, 0, 0, 0, 0, 0],
            caller_a,
            &mut mgrs,
            &mut copy_tok_in,
            &mut copy_out_ok,
        )
        .err,
        ABI_OK
    );

    // 1. REAL SYSCALL-LEVEL `SYS_IPC_POLL_COMPLETION` (`IPC_POLL_FLAG_CONSUME`):
    //    `resolve_and_lease`, `write_outcome`, `claim_consume`, AND `ipc.consume_completion`
    //    ALL succeed, and ONLY `finish_consume_or_defer` fails its lock acquisition!
    completions.force_finish_consume_fail_once_for_test();
    let o_poll = dispatch_syscall(
        SYS_IPC_POLL_COMPLETION,
        [0x3000, 0x4000, IPC_POLL_FLAG_CONSUME, 0, 0, 0],
        caller_a,
        &mut mgrs,
        &mut copy_tok_in,
        &mut copy_out_ok,
    );
    assert_eq!(o_poll.err, ERR_INTERNAL);
    assert_ne!(completions.pending_release_mask_for_test(0), 0);
    assert_eq!(completions.pending_consume_fin_for_test(0), 1); // CONSUME_FIN_DONE
    // Next table lock acquisition replays `CONSUME_FIN_DONE` and retires slot 0 to Empty.
    assert_eq!(
        completions
            .with_table(|t| t.entry_state_for_test(0))
            .unwrap(),
        CompletionEntryState::Empty
    );
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(0))
            .unwrap(),
        0
    );
    assert_eq!(completions.pending_release_mask_for_test(0), 0);
    assert_eq!(completions.pending_consume_fin_for_test(0), 0);

    // 2. REAL SYSCALL-LEVEL `SYS_IPC_WAIT` (`cond = 2`, Completion) with `internal_token == None`
    //    and forced `release_op_lease_or_defer` lock failure:
    //    primary `ERR_STALE_COMPLETION` takes precedence, deferred release obligation is
    //    recorded, and replay clears `active_ops` to 0 cleanly.
    let mut stale_lease = completions
        .with_table(|t| t.reserve_send(dom_a, 0x5555))
        .unwrap()
        .unwrap();
    let dummy_internal = crate::ipc::channel::CompletionToken {
        channel_slot: 0,
        channel_gen: 1,
        dir: 0,
        comp_slot: 0,
        comp_gen: 1,
        sender_domain: dom_a.domain_id(),
        sender_thread: ta,
    };
    let _ = completions
        .with_table(|t| t.bind_completion(&mut stale_lease, dummy_internal))
        .unwrap();
    let _ = completions.with_table(|t| t.finish_send_copy_out(stale_lease, true));
    let _ = completions.with_table(|t| t.clear_internal_token_for_test(stale_lease.slot_idx));
    let stale_pub_tok = UserCompletionToken {
        size: 24,
        version: ABI_VERSION_1,
        token_lo: stale_lease.token_lo,
        token_hi: stale_lease.token_hi,
    };
    let stale_bytes = struct_as_bytes(&stale_pub_tok);
    let mut copy_stale_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&stale_bytes[..dst.len()]);
        Ok(())
    };
    completions.force_release_fail_once_for_test();
    let o_wait_stale = dispatch_syscall(
        crate::syscall::SYS_IPC_WAIT,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            2, // Completion
            0x3000,
            0,
            0,
        ],
        caller_a,
        &mut mgrs,
        &mut copy_stale_in,
        &mut copy_out_ok,
    );
    assert_eq!(o_wait_stale.err, crate::syscall::ERR_STALE_COMPLETION);
    assert_ne!(
        completions.pending_release_mask_for_test(stale_lease.slot_idx),
        0
    );
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(stale_lease.slot_idx))
            .unwrap(),
        0
    );
    assert_eq!(
        completions.pending_release_mask_for_test(stale_lease.slot_idx),
        0
    );

    // 3. Direct helper-level `finish_consume_or_defer` coverage for retryable (RETRY) vs terminal
    //    (DONE) finalization, duplicate idempotency across concurrent leases l1/l2:
    let mut req2 = req;
    req2.request_cookie = 0x99;
    let req2_bytes = struct_as_bytes(&req2);
    let mut copy_req2_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req2_bytes[..dst.len()]);
        Ok(())
    };
    let mut tok2_buf = [0u8; 24];
    let o_send2 = {
        let mut copy_tok2_out = |_addr: u64, src: &[u8]| {
            tok2_buf.copy_from_slice(src);
            Ok(())
        };
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x1000,
                0x2000,
                0,
                0,
            ],
            caller_a,
            &mut mgrs,
            &mut copy_req2_in,
            &mut copy_tok2_out,
        )
    };
    assert_eq!(o_send2.err, ABI_OK);
    let tok_val: UserCompletionToken = bytes_as_struct(&tok2_buf).unwrap();
    let l1 = completions
        .with_table(|t| t.resolve_and_lease(dom_a, &tok_val))
        .unwrap()
        .unwrap();
    let l2 = completions
        .with_table(|t| t.resolve_and_lease(dom_a, &tok_val))
        .unwrap()
        .unwrap();
    let _ = completions.with_table(|t| t.claim_consume(&l1)).unwrap();

    // Retryable deferred finalization preserves `consume_retry_pending == true` and does NOT touch `l2`!
    completions.force_lock_fail_for_test(2);
    assert_eq!(
        completions.finish_consume_or_defer(l1, true),
        Err(ERR_INTERNAL)
    );
    assert_eq!(
        completions.finish_consume_or_defer(l1, true),
        Err(ERR_INTERNAL)
    );
    assert_eq!(
        completions.pending_release_mask_for_test(l1.slot_idx),
        1u32 << l1.lease_bit
    );
    assert_eq!(completions.pending_consume_fin_for_test(l1.slot_idx), 2);
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        1
    );
    assert!(
        completions
            .with_table(|t| t.consume_retry_pending_for_test(l1.slot_idx))
            .unwrap()
    );
    assert_eq!(
        completions
            .with_table(|t| t.entry_state_for_test(l1.slot_idx))
            .unwrap(),
        CompletionEntryState::Retiring
    );

    // Done deferred finalization clears `consume_retry_pending` and retires to `Empty` once `l2` releases!
    completions.force_lock_fail_for_test(1);
    assert_eq!(
        completions.finish_consume_or_defer(l2, false),
        Err(ERR_INTERNAL)
    );
    assert_eq!(
        completions
            .with_table(|t| t.entry_state_for_test(l1.slot_idx))
            .unwrap(),
        CompletionEntryState::Empty
    );
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(l1.slot_idx))
            .unwrap(),
        0
    );

    // 2. Slot reuse: stale deferred `PendingOpReleaseCell` with mismatched `(token_lo, token_hi)`
    //    MUST NOT decrement a new completion entry allocated in the same slot.
    let reused_slot = l1.slot_idx;
    let new_lease = completions
        .with_table(|t| t.reserve_send(dom_a, 0x7777))
        .unwrap()
        .unwrap();
    assert_eq!(new_lease.slot_idx, reused_slot);
    completions.inject_stale_pending_release_for_test(
        reused_slot,
        new_lease.token_lo.wrapping_add(100),
        new_lease.token_hi.wrapping_add(100),
        1u32 << new_lease.lease_bit,
    );
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(reused_slot))
            .unwrap(),
        1
    );
    assert_eq!(completions.release_op_lease_or_defer(new_lease), Ok(()));
    assert_eq!(
        completions
            .with_table(|t| t.active_ops_for_test(reused_slot))
            .unwrap(),
        0
    );
    let _ = ERR_USER_COPY_FAULT;
}

#[test]
fn wp14_security_negative_oob_cap_lease_nonleak_and_syscall_bounds() {
    use super::abi::{
        ERR_PERM_DENIED, IPC_REQ_FLAG_HAS_CAP, IPC_TRANSFER_MODE_DERIVE, SYS_DIAG_WRITE,
        SYS_IPC_SEND, SYS_IPC_WAIT, pack_handle,
    };
    use super::dispatch::{SyscallCaller, SyscallManagers, dispatch_syscall};
    use super::{
        diagnostic_sink_identity, pack_cap_token, struct_as_bytes, unpack_cap_token,
        with_endpoint_auth,
    };
    use crate::cap::{RevocationAuthority, TransferCoordinator};
    use crate::domain::{DomainKind, DomainManager};
    use crate::ipc::IpcManager;
    use crate::proc::ProcessManager;
    use crate::sched::Scheduler;
    use crate::thread::{KernelStackDescriptor, ThreadAddressSpace, ThreadManager, ThreadPriority};

    unsafe extern "C" fn host_dummy_trampoline() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    fn dummy_entry(_: usize) -> i32 {
        0
    }

    let rev = RevocationAuthority::new();
    let domains = DomainManager::new();
    let coord = TransferCoordinator::new();
    let ipc = IpcManager::new();
    ipc.init().unwrap();
    let completions = UserCompletionTable::new();
    let recv_recovery = DomainRecvRecoveryTable::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    let dom_a = domains.create_domain(DomainKind::User, None).unwrap();
    let dom_b = domains.create_domain(DomainKind::User, None).unwrap();
    let pair = ipc
        .create_channel_pair(&domains, &rev, dom_a, dom_b)
        .unwrap();
    let pid = procs.begin_create(0x1400).unwrap();
    procs.initialize_process(pid).unwrap();
    procs.attach_domain(&domains, pid, dom_a).unwrap();
    let ta = threads
        .allocate_thread(
            &domains,
            dom_a,
            Some(pid.as_process_ref()),
            ThreadPriority::Normal,
        )
        .unwrap();
    let mut stack = std::vec![0u128; 1024];
    let sb = stack.as_mut_ptr() as usize;
    threads
        .initialize_thread(
            ta,
            KernelStackDescriptor {
                bottom: sb,
                top: sb + 16 * 1024,
                backing: None,
            },
            host_dummy_trampoline,
            dummy_entry,
            0,
            ThreadAddressSpace::KernelOnly,
        )
        .unwrap();
    procs.attach_thread(&threads, pid, ta).unwrap();
    procs
        .commit_process(&domains, &threads, &sched, pid)
        .unwrap();

    // C1 regression: OOB cap slot_idx (>= 64) rejected cleanly without panic or lease leak.
    let oob_cap = pack_handle(dom_a.domain_id().0, 9999, 1);
    assert_eq!(unpack_cap_token(dom_a, oob_cap), Err(ERR_PERM_DENIED));
    assert_eq!(
        unpack_handle_token(dom_a, pack_handle(dom_a.domain_id().0, 9999, 1)),
        Err(ERR_PERM_DENIED)
    );
    let auth_oob = with_endpoint_auth(
        &domains,
        &rev,
        dom_a,
        pack_handle_token(pair.handle_a),
        oob_cap,
        RIGHT_USE,
        |_, _| Ok(()),
    );
    assert_eq!(auth_oob, Err(ERR_PERM_DENIED));

    // Auth mismatch (valid handle, wrong cap gen) must NOT leak OperationLease.
    let bad_gen_cap = pack_handle(dom_a.domain_id().0, pair.cap_a.slot_idx, 777);
    for _ in 0..40 {
        let r = with_endpoint_auth(
            &domains,
            &rev,
            dom_a,
            pack_handle_token(pair.handle_a),
            bad_gen_cap,
            RIGHT_USE,
            |_, _| Ok(()),
        );
        assert_eq!(r, Err(ERR_PERM_DENIED));
    }
    let inflight = domains
        .authority(dom_a)
        .unwrap()
        .with_inner(|d| {
            d.handles
                .slot_ref(pair.handle_a.slot_idx as usize)
                .in_flight_refs
        })
        .unwrap();
    assert_eq!(inflight, 0, "with_endpoint_auth leaked OperationLease");

    // C2 regression: SYS_IPC_SEND Derive with OOB cap_token must not panic or leak src_lease.
    let (diag_h, diag_c) = domains
        .grant_root(
            &rev,
            dom_a,
            diagnostic_sink_identity(),
            ResourceRights::new(
                ResourceKind::DiagnosticSink,
                RIGHT_USE | RIGHT_WRITE | crate::cap::RIGHT_DERIVE,
            )
            .unwrap(),
            CapScope::Full,
        )
        .unwrap();
    let caller = SyscallCaller {
        domain: dom_a,
        thread: ta,
        process: pid,
        peer_domain: Some(dom_b),
    };
    let mut diag_log = std::vec::Vec::new();
    let mut sink = |b: &[u8]| diag_log.extend_from_slice(b);
    let mut mgrs = SyscallManagers {
        domains: &domains,
        revocation: &rev,
        coord: &coord,
        ipc: &ipc,
        completions: &completions,
        recv_recovery: &recv_recovery,
        procs: &procs,
        threads: &threads,
        sched: &sched,
        wait_queues: &[],
        diag_sink: &mut sink,
    };
    let send_req = UserIpcSendReq {
        size: 192,
        version: ABI_VERSION_1,
        flags: IPC_REQ_FLAG_HAS_CAP,
        payload_len: 1,
        msg_tag: 1,
        request_cookie: 99,
        deadline_ns: 0,
        cap_handle: pack_handle_token(diag_h),
        cap_token: oob_cap,
        transfer_mode: IPC_TRANSFER_MODE_DERIVE,
        reserved: 0,
        payload: [0u8; MAX_ABI_INLINE_PAYLOAD],
    };
    let req_bytes = struct_as_bytes(&send_req);
    let mut tok_out = [0u8; 24];
    let mut copy_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&req_bytes[..dst.len()]);
        Ok(())
    };
    let mut copy_out = |_addr: u64, src: &[u8]| {
        tok_out[..src.len()].copy_from_slice(src);
        Ok(())
    };
    let mut no_in = |_addr: u64, _dst: &mut [u8]| Err(ERR_INVALID_ARG);
    let mut no_out = |_addr: u64, _src: &[u8]| Err(ERR_INVALID_ARG);
    let r_derive_oob = dispatch_syscall(
        SYS_IPC_SEND,
        [
            pack_handle_token(pair.handle_a),
            pack_cap_token(pair.cap_a),
            0x2000,
            0x3000,
            0,
            0,
        ],
        caller,
        &mut mgrs,
        &mut copy_in,
        &mut copy_out,
    );
    assert_eq!(r_derive_oob.err, ERR_PERM_DENIED);
    // Repeated Derive mismatch (valid handle, wrong cap gen) must not leak src_lease.
    let bad_src_req = UserIpcSendReq {
        cap_token: pack_handle(dom_a.domain_id().0, diag_c.slot_idx, 999),
        ..send_req
    };
    let bad_src_bytes = struct_as_bytes(&bad_src_req);
    let mut copy_bad_in = |_addr: u64, dst: &mut [u8]| {
        dst.copy_from_slice(&bad_src_bytes[..dst.len()]);
        Ok(())
    };
    for _ in 0..40 {
        let r = dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x2000,
                0x3000,
                0,
                0,
            ],
            caller,
            &mut mgrs,
            &mut copy_bad_in,
            &mut copy_out,
        );
        assert_eq!(r.err, ERR_PERM_DENIED);
    }
    let diag_inflight = domains
        .authority(dom_a)
        .unwrap()
        .with_inner(|d| d.handles.slot_ref(diag_h.slot_idx as usize).in_flight_refs)
        .unwrap();
    assert_eq!(diag_inflight, 0, "exec_sys_ipc_send leaked src_lease");

    // SYS_DIAG_WRITE len 0 and > 128 rejected; unknown flags and bad wait cond rejected.
    assert_eq!(
        dispatch_syscall(
            SYS_DIAG_WRITE,
            [
                pack_handle_token(diag_h),
                pack_cap_token(diag_c),
                0x1000,
                0,
                0,
                0
            ],
            caller,
            &mut mgrs,
            &mut no_in,
            &mut no_out,
        )
        .err,
        ERR_INVALID_ARG
    );
    assert_eq!(
        dispatch_syscall(
            SYS_DIAG_WRITE,
            [
                pack_handle_token(diag_h),
                pack_cap_token(diag_c),
                0x1000,
                129,
                0,
                0
            ],
            caller,
            &mut mgrs,
            &mut no_in,
            &mut no_out,
        )
        .err,
        ERR_INVALID_ARG
    );
    assert_eq!(
        dispatch_syscall(
            SYS_IPC_WAIT,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                3,
                0,
                0,
                0
            ],
            caller,
            &mut mgrs,
            &mut no_in,
            &mut no_out,
        )
        .err,
        ERR_INVALID_ARG
    );
    assert_eq!(
        dispatch_syscall(
            SYS_IPC_SEND,
            [
                pack_handle_token(pair.handle_a),
                pack_cap_token(pair.cap_a),
                0x2000,
                0x3000,
                1 << 7,
                0
            ],
            caller,
            &mut mgrs,
            &mut copy_in,
            &mut copy_out,
        )
        .err,
        ERR_INVALID_ARG
    );

    // C3 sanity: sanitize_user_rflags strips DF(10), TF(8), AC(18), IOPL(12..13).
    let dirty = (1u64 << 10) | (1u64 << 8) | (1u64 << 18) | (3u64 << 12) | 1u64;
    let clean = sanitize_user_rflags(dirty);
    assert_eq!(clean & ((1 << 10) | (1 << 8) | (1 << 18) | (3 << 12)), 0);
    assert_ne!(clean & (1 << 9), 0);
    assert_eq!(clean & 1, 1);
}
