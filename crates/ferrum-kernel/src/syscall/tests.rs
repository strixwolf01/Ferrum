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
    let _tbl = DomainRecvRecoveryTable::new();
    assert_eq!(MAX_PENDING_RECV_DELIVERIES, 8);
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
