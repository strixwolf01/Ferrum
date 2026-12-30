// SPDX-License-Identifier: GPL-2.0-or-later

//! Bounded, defensive ACPI RSDP v1/v2, XSDT/RSDT, and MADT (`"APIC"`) parser (`PLAT-001`).
//!
//! Pure `&[u8]` parsers validate signatures, lengths, checksums, alignment, address bounds,
//! and record boundaries before any field is consumed. No heap allocation.

use crate::boot::PhysAddrWidth;

pub const MAX_ACPI_TABLE_BYTES: usize = 64 * 1024;
pub const MAX_SDT_ENTRIES: usize = 64;
pub const MAX_LAPICS: usize = 16;
pub const MAX_IOAPICS: usize = 4;
pub const MAX_ISOS: usize = 24;
pub const MAX_LAPIC_NMIS: usize = 8;

const RSDP_V1_LEN: usize = 20;
const RSDP_V2_MIN_LEN: usize = 36;
const SDT_HEADER_LEN: usize = 36;
const MADT_HEADER_LEN: usize = 44;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiError {
    NoRsdp,
    BadSignature,
    BadChecksum,
    BadLength,
    UnsupportedRevision,
    PhysAddressOutOfRange,
    MisalignedAddress,
    UnmappedTable,
    MadtNotFound,
    MalformedMadtEntry,
    InvalidIsoFlags,
    CapacityExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RsdpInfo {
    pub revision: u8,
    pub rsdt_addr: u32,
    pub xsdt_addr: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polarity {
    ConformsToBus,
    ActiveHigh,
    ActiveLow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerMode {
    ConformsToBus,
    Edge,
    Level,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LapicEntry {
    pub acpi_processor_uid: u8,
    pub apic_id: u8,
    pub flags: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub phys_addr: u64,
    pub gsi_base: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoEntry {
    pub bus: u8,
    pub irq_source: u8,
    pub gsi: u32,
    pub polarity: Polarity,
    pub trigger: TriggerMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LapicNmiEntry {
    pub acpi_processor_uid: u8,
    pub polarity: Polarity,
    pub trigger: TriggerMode,
    pub lint: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadtInfo {
    pub lapic_phys_addr: u64,
    pub flags: u32,
    pub lapics: [Option<LapicEntry>; MAX_LAPICS],
    pub lapic_count: usize,
    pub ioapics: [Option<IoApicEntry>; MAX_IOAPICS],
    pub ioapic_count: usize,
    pub isos: [Option<IsoEntry>; MAX_ISOS],
    pub iso_count: usize,
    pub nmis: [Option<LapicNmiEntry>; MAX_LAPIC_NMIS],
    pub nmi_count: usize,
}

impl MadtInfo {
    pub const fn empty(lapic_phys_addr: u64, flags: u32) -> Self {
        Self {
            lapic_phys_addr,
            flags,
            lapics: [None; MAX_LAPICS],
            lapic_count: 0,
            ioapics: [None; MAX_IOAPICS],
            ioapic_count: 0,
            isos: [None; MAX_ISOS],
            iso_count: 0,
            nmis: [None; MAX_LAPIC_NMIS],
            nmi_count: 0,
        }
    }

    pub const fn has_dual_8259(&self) -> bool {
        (self.flags & 1) != 0
    }
}

/// Abstract physical memory reader for host-testable ACPI table discovery.
pub trait AcpiPhysReader {
    fn read_bytes(&mut self, phys_addr: u64, dst: &mut [u8]) -> Result<(), AcpiError>;
}

/// Adapts a temporary VMM `RO+NX` physical-read closure to [`AcpiPhysReader`].
pub struct ClosureAcpiReader<F>(pub F);

impl<F> AcpiPhysReader for ClosureAcpiReader<F>
where
    F: FnMut(u64, &mut [u8]) -> Result<(), AcpiError>,
{
    fn read_bytes(&mut self, phys_addr: u64, dst: &mut [u8]) -> Result<(), AcpiError> {
        (self.0)(phys_addr, dst)
    }
}

fn acpi_checksum_valid(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn decode_iso_flags(flags: u16) -> Result<(Polarity, TriggerMode), AcpiError> {
    let pol = match flags & 0b11 {
        0b00 => Polarity::ConformsToBus,
        0b01 => Polarity::ActiveHigh,
        0b11 => Polarity::ActiveLow,
        _ => return Err(AcpiError::InvalidIsoFlags), // 0b10 is reserved per ACPI 6.5 Table 5.26
    };
    let trig = match (flags >> 2) & 0b11 {
        0b00 => TriggerMode::ConformsToBus,
        0b01 => TriggerMode::Edge,
        0b11 => TriggerMode::Level,
        _ => return Err(AcpiError::InvalidIsoFlags), // 0b10 is reserved
    };
    Ok((pol, trig))
}

/// Validates and parses an ACPI RSDP v1 (20 B) or v2+ (36 B) byte slice.
pub fn parse_rsdp(bytes: &[u8], phys_width: PhysAddrWidth) -> Result<RsdpInfo, AcpiError> {
    if bytes.len() < RSDP_V1_LEN {
        return Err(AcpiError::BadLength);
    }
    if &bytes[0..8] != b"RSD PTR " {
        return Err(AcpiError::BadSignature);
    }
    if !acpi_checksum_valid(&bytes[..RSDP_V1_LEN]) {
        return Err(AcpiError::BadChecksum);
    }
    let revision = bytes[15];
    let rsdt_addr = read_u32(bytes, 16);
    if revision == 0 {
        if rsdt_addr == 0 {
            return Err(AcpiError::BadLength);
        }
        return Ok(RsdpInfo {
            revision,
            rsdt_addr,
            xsdt_addr: None,
        });
    }
    if revision >= 2 {
        if bytes.len() < RSDP_V2_MIN_LEN {
            return Err(AcpiError::BadLength);
        }
        let ext_len = read_u32(bytes, 20) as usize;
        if !(RSDP_V2_MIN_LEN..=MAX_ACPI_TABLE_BYTES).contains(&ext_len) || ext_len > bytes.len() {
            return Err(AcpiError::BadLength);
        }
        if !acpi_checksum_valid(&bytes[..ext_len]) {
            return Err(AcpiError::BadChecksum);
        }
        let xsdt = read_u64(bytes, 24);
        if xsdt == 0 || xsdt >= phys_width.exclusive_limit() {
            return Err(AcpiError::PhysAddressOutOfRange);
        }
        if (xsdt & 0x3) != 0 {
            return Err(AcpiError::MisalignedAddress);
        }
        return Ok(RsdpInfo {
            revision,
            rsdt_addr,
            xsdt_addr: Some(xsdt),
        });
    }
    Err(AcpiError::UnsupportedRevision)
}

fn validate_sdt_header(bytes: &[u8], expected_sig: &[u8; 4]) -> Result<usize, AcpiError> {
    if bytes.len() < SDT_HEADER_LEN {
        return Err(AcpiError::BadLength);
    }
    if &bytes[0..4] != expected_sig {
        return Err(AcpiError::BadSignature);
    }
    let total_len = read_u32(bytes, 4) as usize;
    if !(SDT_HEADER_LEN..=MAX_ACPI_TABLE_BYTES).contains(&total_len) || total_len > bytes.len() {
        return Err(AcpiError::BadLength);
    }
    if !acpi_checksum_valid(&bytes[..total_len]) {
        return Err(AcpiError::BadChecksum);
    }
    Ok(total_len)
}

/// Parses physical table pointers from an ACPI `XSDT` (64-bit entries).
pub fn parse_xsdt_entries(
    bytes: &[u8],
    phys_width: PhysAddrWidth,
    out: &mut [u64; MAX_SDT_ENTRIES],
) -> Result<usize, AcpiError> {
    let total_len = validate_sdt_header(bytes, b"XSDT")?;
    let payload_len = total_len - SDT_HEADER_LEN;
    if !payload_len.is_multiple_of(8) {
        return Err(AcpiError::BadLength);
    }
    let count = payload_len / 8;
    if count > MAX_SDT_ENTRIES {
        return Err(AcpiError::CapacityExceeded);
    }
    let limit = phys_width.exclusive_limit();
    for (i, slot) in out.iter_mut().enumerate().take(count) {
        let addr = read_u64(bytes, SDT_HEADER_LEN + i * 8);
        if addr == 0 || addr >= limit {
            return Err(AcpiError::PhysAddressOutOfRange);
        }
        *slot = addr;
    }
    Ok(count)
}

/// Parses physical table pointers from an ACPI `RSDT` (32-bit entries).
pub fn parse_rsdt_entries(
    bytes: &[u8],
    phys_width: PhysAddrWidth,
    out: &mut [u64; MAX_SDT_ENTRIES],
) -> Result<usize, AcpiError> {
    let total_len = validate_sdt_header(bytes, b"RSDT")?;
    let payload_len = total_len - SDT_HEADER_LEN;
    if !payload_len.is_multiple_of(4) {
        return Err(AcpiError::BadLength);
    }
    let count = payload_len / 4;
    if count > MAX_SDT_ENTRIES {
        return Err(AcpiError::CapacityExceeded);
    }
    let limit = phys_width.exclusive_limit();
    for (i, slot) in out.iter_mut().enumerate().take(count) {
        let addr = read_u32(bytes, SDT_HEADER_LEN + i * 4) as u64;
        if addr == 0 || addr >= limit {
            return Err(AcpiError::PhysAddressOutOfRange);
        }
        *slot = addr;
    }
    Ok(count)
}

/// Validates and parses an ACPI MADT (`"APIC"`) table slice.
pub fn parse_madt(bytes: &[u8], phys_width: PhysAddrWidth) -> Result<MadtInfo, AcpiError> {
    if bytes.len() < MADT_HEADER_LEN {
        return Err(AcpiError::BadLength);
    }
    let total_len = validate_sdt_header(bytes, b"APIC")?;
    if total_len < MADT_HEADER_LEN {
        return Err(AcpiError::BadLength);
    }
    let mut info = MadtInfo::empty(read_u32(bytes, 36) as u64, read_u32(bytes, 40));
    let mut off = MADT_HEADER_LEN;
    while off < total_len {
        if off + 2 > total_len {
            return Err(AcpiError::MalformedMadtEntry);
        }
        let rec_type = bytes[off];
        let rec_len = bytes[off + 1] as usize;
        if rec_len < 2 || off + rec_len > total_len {
            return Err(AcpiError::MalformedMadtEntry);
        }
        let rec = &bytes[off..off + rec_len];
        match rec_type {
            0 => {
                // Processor Local APIC (8 bytes)
                if rec_len < 8 {
                    return Err(AcpiError::MalformedMadtEntry);
                }
                if info.lapic_count >= MAX_LAPICS {
                    return Err(AcpiError::CapacityExceeded);
                }
                info.lapics[info.lapic_count] = Some(LapicEntry {
                    acpi_processor_uid: rec[2],
                    apic_id: rec[3],
                    flags: read_u32(rec, 4),
                });
                info.lapic_count += 1;
            }
            1 => {
                // I/O APIC (12 bytes)
                if rec_len < 12 {
                    return Err(AcpiError::MalformedMadtEntry);
                }
                let addr = read_u32(rec, 4) as u64;
                if addr == 0 || (addr & 0xFFF) != 0 || addr >= phys_width.exclusive_limit() {
                    return Err(AcpiError::PhysAddressOutOfRange);
                }
                if info.ioapic_count >= MAX_IOAPICS {
                    return Err(AcpiError::CapacityExceeded);
                }
                info.ioapics[info.ioapic_count] = Some(IoApicEntry {
                    id: rec[2],
                    phys_addr: addr,
                    gsi_base: read_u32(rec, 8),
                });
                info.ioapic_count += 1;
            }
            2 => {
                // Interrupt Source Override (10 bytes)
                if rec_len < 10 {
                    return Err(AcpiError::MalformedMadtEntry);
                }
                let (polarity, trigger) = decode_iso_flags(read_u16(rec, 8))?;
                if info.iso_count >= MAX_ISOS {
                    return Err(AcpiError::CapacityExceeded);
                }
                info.isos[info.iso_count] = Some(IsoEntry {
                    bus: rec[2],
                    irq_source: rec[3],
                    gsi: read_u32(rec, 4),
                    polarity,
                    trigger,
                });
                info.iso_count += 1;
            }
            4 => {
                // Local APIC NMI (6 bytes)
                if rec_len < 6 {
                    return Err(AcpiError::MalformedMadtEntry);
                }
                let (polarity, trigger) = decode_iso_flags(read_u16(rec, 3))?;
                if info.nmi_count >= MAX_LAPIC_NMIS {
                    return Err(AcpiError::CapacityExceeded);
                }
                info.nmis[info.nmi_count] = Some(LapicNmiEntry {
                    acpi_processor_uid: rec[2],
                    polarity,
                    trigger,
                    lint: rec[5],
                });
                info.nmi_count += 1;
            }
            5 => {
                // Local APIC Address Override (12 bytes)
                if rec_len < 12 {
                    return Err(AcpiError::MalformedMadtEntry);
                }
                let addr64 = read_u64(rec, 4);
                if addr64 == 0 || (addr64 & 0xFFF) != 0 || addr64 >= phys_width.exclusive_limit() {
                    return Err(AcpiError::PhysAddressOutOfRange);
                }
                info.lapic_phys_addr = addr64;
            }
            _ => {}
        }
        off += rec_len;
    }

    if info.lapic_phys_addr == 0
        || (info.lapic_phys_addr & 0xFFF) != 0
        || info.lapic_phys_addr >= phys_width.exclusive_limit()
    {
        return Err(AcpiError::PhysAddressOutOfRange);
    }
    Ok(info)
}

/// Discovers and validates the ACPI MADT starting from `rsdp_phys` using `reader`.
/// Uses a bounded stack buffer (`4 KiB` per table header/body) — zero heap allocation.
pub fn discover_madt(
    reader: &mut impl AcpiPhysReader,
    rsdp_phys: u64,
    phys_width: PhysAddrWidth,
) -> Result<MadtInfo, AcpiError> {
    const BUF_CAP: usize = 4096;
    if rsdp_phys == 0 || rsdp_phys >= phys_width.exclusive_limit() {
        return Err(AcpiError::NoRsdp);
    }
    let mut rsdp_buf = [0u8; RSDP_V2_MIN_LEN];
    reader.read_bytes(rsdp_phys, &mut rsdp_buf)?;
    let rsdp = parse_rsdp(&rsdp_buf, phys_width)?;

    let (sdt_phys, use_xsdt) = match rsdp.xsdt_addr {
        Some(x) => (x, true),
        None => (rsdp.rsdt_addr as u64, false),
    };
    let mut hdr = [0u8; SDT_HEADER_LEN];
    reader.read_bytes(sdt_phys, &mut hdr)?;
    let sdt_len = read_u32(&hdr, 4) as usize;
    if !(SDT_HEADER_LEN..=BUF_CAP).contains(&sdt_len) {
        return Err(AcpiError::BadLength);
    }
    let mut sdt_buf = [0u8; BUF_CAP];
    reader.read_bytes(sdt_phys, &mut sdt_buf[..sdt_len])?;

    let mut entries = [0u64; MAX_SDT_ENTRIES];
    let count = if use_xsdt {
        parse_xsdt_entries(&sdt_buf[..sdt_len], phys_width, &mut entries)?
    } else {
        parse_rsdt_entries(&sdt_buf[..sdt_len], phys_width, &mut entries)?
    };

    for &tbl_phys in &entries[..count] {
        let mut thdr = [0u8; SDT_HEADER_LEN];
        if reader.read_bytes(tbl_phys, &mut thdr).is_err() {
            continue;
        }
        if &thdr[0..4] != b"APIC" {
            continue;
        }
        let mlen = read_u32(&thdr, 4) as usize;
        if !(MADT_HEADER_LEN..=BUF_CAP).contains(&mlen) {
            return Err(AcpiError::BadLength);
        }
        let mut mbuf = [0u8; BUF_CAP];
        reader.read_bytes(tbl_phys, &mut mbuf[..mlen])?;
        return parse_madt(&mbuf[..mlen], phys_width);
    }
    Err(AcpiError::MadtNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix_checksum(buf: &mut [u8]) {
        let sum = buf.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        buf[9] = buf[9].wrapping_sub(sum);
    }

    fn build_valid_madt() -> [u8; 44 + 8 + 12 + 10 + 12] {
        let mut b = [0u8; 86];
        let blen = b.len() as u32;
        b[0..4].copy_from_slice(b"APIC");
        b[4..8].copy_from_slice(&blen.to_le_bytes());
        b[8] = 5;
        b[36..40].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
        b[40..44].copy_from_slice(&1u32.to_le_bytes()); // dual 8259
        // Type 0: LAPIC (off 44)
        b[44] = 0;
        b[45] = 8;
        b[46] = 0;
        b[47] = 0;
        b[48..52].copy_from_slice(&1u32.to_le_bytes());
        // Type 1: IOAPIC (off 52)
        b[52] = 1;
        b[53] = 12;
        b[54] = 2;
        b[56..60].copy_from_slice(&0xFEC0_0000u32.to_le_bytes());
        b[60..64].copy_from_slice(&0u32.to_le_bytes());
        // Type 2: ISO IRQ0 -> GSI 2, active high edge (off 64)
        b[64] = 2;
        b[65] = 10;
        b[66] = 0;
        b[67] = 0;
        b[68..72].copy_from_slice(&2u32.to_le_bytes());
        b[72..74].copy_from_slice(&0b0101u16.to_le_bytes());
        // Type 5: 64-bit LAPIC override (off 74)
        b[74] = 5;
        b[75] = 12;
        b[78..86].copy_from_slice(&0xFEE0_0000u64.to_le_bytes());
        fix_checksum(&mut b);
        b
    }

    #[test]
    fn rsdp_xsdt_and_madt_validation_positive_and_negative() {
        let w = PhysAddrWidth::new(36).unwrap();

        // Valid RSDP v2
        let mut rsdp = [0u8; 36];
        rsdp[0..8].copy_from_slice(b"RSD PTR ");
        rsdp[15] = 2;
        rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x0010_0000u64.to_le_bytes());
        let s1 = rsdp[..20].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        rsdp[8] = 0u8.wrapping_sub(s1);
        let s2 = rsdp.iter().fold(0u8, |a, &x| a.wrapping_add(x));
        rsdp[32] = 0u8.wrapping_sub(s2);
        let parsed = parse_rsdp(&rsdp, w).unwrap();
        assert_eq!(parsed.revision, 2);
        assert_eq!(parsed.xsdt_addr, Some(0x0010_0000));

        // Bad signature & bad checksum
        let mut bad_sig = rsdp;
        bad_sig[0] = b'X';
        assert_eq!(parse_rsdp(&bad_sig, w), Err(AcpiError::BadSignature));
        let mut bad_ck = rsdp;
        bad_ck[9] ^= 1;
        assert_eq!(parse_rsdp(&bad_ck, w), Err(AcpiError::BadChecksum));
        assert_eq!(parse_rsdp(&rsdp[..10], w), Err(AcpiError::BadLength));

        // Valid MADT
        let madt_bytes = build_valid_madt();
        let madt = parse_madt(&madt_bytes, w).unwrap();
        assert_eq!(madt.lapic_phys_addr, 0xFEE0_0000);
        assert!(madt.has_dual_8259());
        assert_eq!(madt.lapic_count, 1);
        assert_eq!(madt.ioapic_count, 1);
        assert_eq!(madt.ioapics[0].unwrap().phys_addr, 0xFEC0_0000);
        assert_eq!(madt.iso_count, 1);
        assert_eq!(madt.isos[0].unwrap().gsi, 2);
        assert_eq!(madt.isos[0].unwrap().polarity, Polarity::ActiveHigh);
        assert_eq!(madt.isos[0].unwrap().trigger, TriggerMode::Edge);

        // Reserved ISO polarity 0b10 rejected
        let mut bad_iso = madt_bytes;
        bad_iso[72..74].copy_from_slice(&0b0010u16.to_le_bytes());
        bad_iso[9] = 0;
        fix_checksum(&mut bad_iso);
        assert_eq!(parse_madt(&bad_iso, w), Err(AcpiError::InvalidIsoFlags));

        // Malformed MADT entry length 0 rejected
        let mut bad_len = madt_bytes;
        bad_len[45] = 0;
        bad_len[9] = 0;
        fix_checksum(&mut bad_len);
        assert_eq!(parse_madt(&bad_len, w), Err(AcpiError::MalformedMadtEntry));
    }
}
