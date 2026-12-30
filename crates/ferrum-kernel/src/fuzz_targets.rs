// SPDX-License-Identifier: GPL-2.0-or-later

//! Deterministic bounded fuzz smoke targets for WP-14 high-value untrusted parsers
//! (`ferrum-abi`, `ELF64`, `BootContract` memory-map normalizer, `ACPI/MADT`, and `IPC` framing).
//!
//! Zero external dependencies; reproducible via `FERRUM_FUZZ_SEED` and `FERRUM_FUZZ_ITERS`.
//! Run longer local campaigns by raising `FERRUM_FUZZ_ITERS` or feeding into `cargo-fuzz`.

use std::vec::Vec;

use crate::boot::{
    BoundedDiagnostics, MemoryClass, NormalizedMemoryMap, PhysAddrWidth, PhysRange,
    RawMemoryRegion, normalize_memory_map_into,
};
use crate::ipc::{IpcMessage, MAX_INLINE_PAYLOAD};
use crate::loader::elf64::{USER_MAX_VADDR, USER_MIN_VADDR, validate_static_elf64};
use crate::platform::acpi::{parse_madt, parse_rsdp, parse_rsdt_entries, parse_xsdt_entries};
use crate::syscall::{decode_ipc_send_msg, decode_wait_condition};

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            *b = self.next_u64() as u8;
        }
    }
}

fn fuzz_cfg(default_seed: u64, default_iters: usize) -> (Rng, usize) {
    let seed = std::env::var("FERRUM_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(default_seed);
    let iters = std::env::var("FERRUM_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(default_iters);
    (Rng(seed), iters)
}

#[test]
fn fuzz_abi_decode_smoke() {
    let (mut rng, iters) = fuzz_cfg(0x4645_5252_0001, 2_000);
    let mut buf = [0u8; 256];
    let mut out = [0u8; ferrum_abi::syscall::MAX_ABI_INLINE_PAYLOAD];
    for _ in 0..iters {
        let len = (rng.next_u64() as usize) % (buf.len() + 1);
        rng.fill(&mut buf[..len]);
        let s = &buf[..len];
        let _ = ferrum_abi::from_bytes::<ferrum_abi::syscall::UserAbiInfo>(s);
        let _ = ferrum_abi::from_bytes::<ferrum_abi::syscall::UserBootInfo>(s)
            .and_then(|v| ferrum_abi::syscall::validate_boot_info(&v));
        let _ = ferrum_abi::from_bytes::<ferrum_abi::syscall::UserCompletionToken>(s)
            .and_then(|v| ferrum_abi::syscall::validate_completion_token(&v));
        if let Ok(req) = ferrum_abi::from_bytes::<ferrum_abi::syscall::UserIpcSendReq>(s) {
            let _ = ferrum_abi::syscall::validate_ipc_send_req(&req);
            let _ = decode_ipc_send_msg(&req, None);
        }
        if let Ok(dec) = ferrum_abi::diag::decode_request(s) {
            // Round-trip invariant: every decoded request re-encodes identically.
            let n = ferrum_abi::diag::encode_request(
                dec.header.op,
                dec.header.flags,
                dec.header.request_id,
                dec.payload,
                &mut out,
            )
            .expect("decoded request must re-encode");
            assert_eq!(&out[..n], s);
        }
        if let Some(resp) = ferrum_abi::diag::decode_response(s) {
            let n = ferrum_abi::diag::encode_response(
                resp.op,
                resp.flags,
                resp.request_id,
                resp.status,
                resp.detail_code,
                &mut out,
            );
            assert_eq!(&out[..n], s);
        }
    }
}

#[test]
fn fuzz_elf64_loader_smoke() {
    let (mut rng, iters) = fuzz_cfg(0x4645_5252_0002, 2_000);
    let mut buf = std::vec![0u8; 2048];
    for i in 0..iters {
        let len = (rng.next_u64() as usize) % (buf.len() + 1);
        rng.fill(&mut buf[..len]);
        if i % 2 == 0 && len >= 64 {
            // Bias half of inputs with valid ELF64 magic/class/endian to reach deeper phdr paths.
            buf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
            buf[4] = 2;
            buf[5] = 1;
            buf[6] = 1;
            buf[16..18].copy_from_slice(&2u16.to_le_bytes());
            buf[18..20].copy_from_slice(&62u16.to_le_bytes());
            buf[20..24].copy_from_slice(&1u32.to_le_bytes());
            buf[52..54].copy_from_slice(&64u16.to_le_bytes());
            buf[54..56].copy_from_slice(&56u16.to_le_bytes());
        }
        if let Ok(elf) = validate_static_elf64(&buf[..len]) {
            assert!(elf.segment_count >= 1);
            for a in 0..elf.segment_count {
                let sa = elf.segments[a];
                assert!(!(sa.writable() && sa.executable()));
                assert!(sa.mem_size > 0);
                assert!(sa.file_size as u64 <= sa.mem_size);
                assert!(sa.file_offset + sa.file_size <= len);
                assert!(sa.page_start >= USER_MIN_VADDR && sa.page_end <= USER_MAX_VADDR);
                assert!(sa.page_start < sa.page_end);
                for &sb in elf.segments[..elf.segment_count].iter().skip(a + 1) {
                    assert!(sa.page_end <= sb.page_start || sb.page_end <= sa.page_start);
                }
            }
        }
    }
}

#[test]
fn fuzz_boot_memmap_smoke() {
    let (mut rng, iters) = fuzz_cfg(0x4645_5252_0003, 1_000);
    let width = PhysAddrWidth::new(36).unwrap();
    let classes = [
        MemoryClass::Usable,
        MemoryClass::BootloaderReclaimable,
        MemoryClass::FirmwareReclaimable,
        MemoryClass::Reserved,
        MemoryClass::Unusable,
        MemoryClass::Device,
        MemoryClass::Unknown,
    ];
    for _ in 0..iters {
        let count = ((rng.next_u64() as usize) % 12) + 1;
        let mut raw = Vec::with_capacity(count);
        for _ in 0..count {
            let base = (rng.next_u64() & 0x0FFF_F000) & !0xFFF;
            let len = (((rng.next_u64() as usize) % 16) as u64 + 1) * 0x1000;
            if let Ok(range) = PhysRange::from_base_len(base, len, width) {
                raw.push(RawMemoryRegion {
                    range,
                    class: classes[(rng.next_u64() as usize) % classes.len()],
                });
            }
        }
        let mut diags = BoundedDiagnostics::new();
        let mut out = NormalizedMemoryMap::new();
        if normalize_memory_map_into(&raw, &[], width, &mut diags, &mut out).is_ok() {
            // Invariant: normalized regions are strictly sorted and non-overlapping.
            for idx in 1..out.len() {
                let prev = out.get(idx - 1).unwrap();
                let cur = out.get(idx).unwrap();
                assert!(prev.range.end() <= cur.range.start());
            }
        }
    }
}

#[test]
fn fuzz_acpi_madt_smoke() {
    let (mut rng, iters) = fuzz_cfg(0x4645_5252_0004, 2_000);
    let width = PhysAddrWidth::new(40).unwrap();
    let mut buf = [0u8; 256];
    let mut entries = [0u64; crate::platform::MAX_SDT_ENTRIES];
    for i in 0..iters {
        let len = (rng.next_u64() as usize) % (buf.len() + 1);
        rng.fill(&mut buf[..len]);
        if i % 3 == 0 && len >= 44 {
            buf[0..4].copy_from_slice(b"APIC");
            buf[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            buf[9] = 0;
            let sum = buf[..len].iter().fold(0u8, |a, &b| a.wrapping_add(b));
            buf[9] = 0u8.wrapping_sub(sum);
        }
        let _ = parse_rsdp(&buf[..len], width);
        let _ = parse_xsdt_entries(&buf[..len], width, &mut entries);
        let _ = parse_rsdt_entries(&buf[..len], width, &mut entries);
        let _ = parse_madt(&buf[..len], width);
    }
}

#[test]
fn fuzz_ipc_frame_smoke() {
    let (mut rng, iters) = fuzz_cfg(0x4645_5252_0005, 2_000);
    let mut buf = [0u8; MAX_INLINE_PAYLOAD + 32];
    for _ in 0..iters {
        let len = (rng.next_u64() as usize) % (buf.len() + 1);
        rng.fill(&mut buf[..len]);
        let ver = rng.next_u64() as u16;
        let flags = rng.next_u64() as u16;
        let cid = rng.next_u64();
        let res = IpcMessage::from_slice(ver, flags, cid, &buf[..len]);
        if len > MAX_INLINE_PAYLOAD {
            assert!(res.is_err());
        }
        if let Ok(msg) = res {
            assert!(msg.validate().is_ok());
            assert_eq!(msg.payload_bytes(), &buf[..len]);
        }
        let _ = decode_wait_condition(rng.next_u64() % 8);
    }
}
