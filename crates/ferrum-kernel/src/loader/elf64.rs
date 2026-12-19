// SPDX-License-Identifier: GPL-2.0-or-later

//! Constrained static ELF64 validator (`WP-10-DESIGN.md` §10).
//!
//! Performs complete, bounded, allocation-free validation *before* any
//! `Process`, `AddressSpace`, PMM frame, or `Thread` allocation occurs.

pub const MAX_USER_ELF_SIZE: usize = 2 * 1024 * 1024;
pub const MAX_USER_ELF_PHDRS: usize = 16;
pub const MAX_USER_LOAD_SEGMENTS: usize = 4;

pub const USER_MIN_VADDR: u64 = 0x0000_0000_0000_4000;
pub const USER_MAX_VADDR: u64 = 0x0000_7FFF_FFFF_F000;
pub const PAGE_SIZE: u64 = 4096;

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EV_CURRENT: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;

const PT_NULL: u32 = 0;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_NOTE: u32 = 4;
const PT_SHLIB: u32 = 5;
const PT_PHDR: u32 = 6;
const PT_TLS: u32 = 7;
const PT_GNU_EH_FRAME: u32 = 0x6474_E550;
const PT_GNU_STACK: u32 = 0x6474_E551;
const PT_GNU_RELRO: u32 = 0x6474_E552;

pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    ImageEmpty,
    ImageTooLarge,
    HeaderTruncated,
    InvalidMagic,
    UnsupportedClass,
    UnsupportedEndian,
    UnsupportedVersion,
    UnsupportedType,
    UnsupportedMachine,
    InvalidHeaderSize,
    TooManyPhdrs,
    InvalidPhdrEntrySize,
    PhdrTableOutOfBounds,
    UnsupportedSegmentType(u32),
    TooManyLoadSegments,
    ExecutableStack,
    WritableAndExecutable,
    ZeroSizedSegment,
    SegmentFileOutOfBounds,
    SegmentSizeMismatch,
    SegmentAlignmentMismatch,
    SegmentAddressOutOfRange,
    SegmentOverflow,
    OverlappingSegments,
    NoLoadSegments,
    EntryNotExecutable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub vaddr: u64,
    pub page_start: u64,
    pub page_end: u64,
    pub file_offset: usize,
    pub file_size: usize,
    pub mem_size: u64,
    pub flags: u32,
}

impl LoadSegment {
    pub const fn empty() -> Self {
        Self {
            vaddr: 0,
            page_start: 0,
            page_end: 0,
            file_offset: 0,
            file_size: 0,
            mem_size: 0,
            flags: 0,
        }
    }

    pub const fn writable(self) -> bool {
        (self.flags & PF_W) != 0
    }

    pub const fn executable(self) -> bool {
        (self.flags & PF_X) != 0
    }

    pub const fn readable(self) -> bool {
        (self.flags & PF_R) != 0
    }

    pub const fn page_count(self) -> u64 {
        (self.page_end - self.page_start) / PAGE_SIZE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedElf64 {
    pub entry: u64,
    pub segment_count: usize,
    pub segments: [LoadSegment; MAX_USER_LOAD_SEGMENTS],
    pub max_page_end: u64,
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let slice = bytes.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn align_down_page(addr: u64) -> u64 {
    addr & !(PAGE_SIZE - 1)
}

fn align_up_page(addr: u64) -> Option<u64> {
    addr.checked_add(PAGE_SIZE - 1)
        .map(|v| v & !(PAGE_SIZE - 1))
}

/// Validates a static ELF64 x86_64 `ET_EXEC` image completely before any allocation.
pub fn validate_static_elf64(bytes: &[u8]) -> Result<ValidatedElf64, ElfError> {
    if bytes.is_empty() {
        return Err(ElfError::ImageEmpty);
    }
    if bytes.len() > MAX_USER_ELF_SIZE {
        return Err(ElfError::ImageTooLarge);
    }
    if bytes.len() < 64 {
        return Err(ElfError::HeaderTruncated);
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(ElfError::InvalidMagic);
    }
    if bytes[4] != ELFCLASS64 {
        return Err(ElfError::UnsupportedClass);
    }
    if bytes[5] != ELFDATA2LSB {
        return Err(ElfError::UnsupportedEndian);
    }
    if bytes[6] != EV_CURRENT {
        return Err(ElfError::UnsupportedVersion);
    }

    let e_type = read_u16_le(bytes, 16).ok_or(ElfError::HeaderTruncated)?;
    let e_machine = read_u16_le(bytes, 18).ok_or(ElfError::HeaderTruncated)?;
    let e_version = read_u32_le(bytes, 20).ok_or(ElfError::HeaderTruncated)?;
    let e_entry = read_u64_le(bytes, 24).ok_or(ElfError::HeaderTruncated)?;
    let e_phoff = read_u64_le(bytes, 32).ok_or(ElfError::HeaderTruncated)?;
    let e_ehsize = read_u16_le(bytes, 52).ok_or(ElfError::HeaderTruncated)?;
    let e_phentsize = read_u16_le(bytes, 54).ok_or(ElfError::HeaderTruncated)?;
    let e_phnum = read_u16_le(bytes, 56).ok_or(ElfError::HeaderTruncated)?;

    if e_type != ET_EXEC {
        return Err(ElfError::UnsupportedType);
    }
    if e_machine != EM_X86_64 {
        return Err(ElfError::UnsupportedMachine);
    }
    if e_version != EV_CURRENT as u32 {
        return Err(ElfError::UnsupportedVersion);
    }
    if e_ehsize < 64 {
        return Err(ElfError::InvalidHeaderSize);
    }
    if e_phentsize < 56 {
        return Err(ElfError::InvalidPhdrEntrySize);
    }
    let phnum = e_phnum as usize;
    if phnum == 0 || phnum > MAX_USER_ELF_PHDRS {
        return Err(ElfError::TooManyPhdrs);
    }
    let phentsize = e_phentsize as usize;
    let ph_table_bytes = phnum
        .checked_mul(phentsize)
        .ok_or(ElfError::PhdrTableOutOfBounds)?;
    let phoff = usize::try_from(e_phoff).map_err(|_| ElfError::PhdrTableOutOfBounds)?;
    let ph_table_end = phoff
        .checked_add(ph_table_bytes)
        .ok_or(ElfError::PhdrTableOutOfBounds)?;
    if ph_table_end > bytes.len() {
        return Err(ElfError::PhdrTableOutOfBounds);
    }

    let mut segments = [LoadSegment::empty(); MAX_USER_LOAD_SEGMENTS];
    let mut seg_count = 0usize;
    let mut max_page_end = 0u64;

    for i in 0..phnum {
        let base = phoff + i * phentsize;
        let p_type = read_u32_le(bytes, base).ok_or(ElfError::PhdrTableOutOfBounds)?;
        let p_flags = read_u32_le(bytes, base + 4).ok_or(ElfError::PhdrTableOutOfBounds)?;
        let p_offset = read_u64_le(bytes, base + 8).ok_or(ElfError::PhdrTableOutOfBounds)?;
        let p_vaddr = read_u64_le(bytes, base + 16).ok_or(ElfError::PhdrTableOutOfBounds)?;
        let p_filesz = read_u64_le(bytes, base + 32).ok_or(ElfError::PhdrTableOutOfBounds)?;
        let p_memsz = read_u64_le(bytes, base + 40).ok_or(ElfError::PhdrTableOutOfBounds)?;

        match p_type {
            PT_NULL | PT_NOTE | PT_PHDR | PT_GNU_EH_FRAME | PT_GNU_RELRO => continue,
            PT_GNU_STACK => {
                if (p_flags & PF_X) != 0 {
                    return Err(ElfError::ExecutableStack);
                }
                continue;
            }
            PT_DYNAMIC | PT_INTERP | PT_SHLIB | PT_TLS => {
                return Err(ElfError::UnsupportedSegmentType(p_type));
            }
            PT_LOAD => {}
            other => {
                return Err(ElfError::UnsupportedSegmentType(other));
            }
        }

        if seg_count >= MAX_USER_LOAD_SEGMENTS {
            return Err(ElfError::TooManyLoadSegments);
        }
        if (p_flags & (PF_W | PF_X)) == (PF_W | PF_X) {
            return Err(ElfError::WritableAndExecutable);
        }
        if p_memsz == 0 {
            return Err(ElfError::ZeroSizedSegment);
        }
        if p_filesz > p_memsz {
            return Err(ElfError::SegmentSizeMismatch);
        }
        let file_offset =
            usize::try_from(p_offset).map_err(|_| ElfError::SegmentFileOutOfBounds)?;
        let file_size = usize::try_from(p_filesz).map_err(|_| ElfError::SegmentFileOutOfBounds)?;
        let file_end = file_offset
            .checked_add(file_size)
            .ok_or(ElfError::SegmentFileOutOfBounds)?;
        if file_end > bytes.len() {
            return Err(ElfError::SegmentFileOutOfBounds);
        }
        if (p_vaddr % PAGE_SIZE) != (p_offset % PAGE_SIZE) {
            return Err(ElfError::SegmentAlignmentMismatch);
        }
        let vaddr_end = p_vaddr
            .checked_add(p_memsz)
            .ok_or(ElfError::SegmentOverflow)?;
        let page_start = align_down_page(p_vaddr);
        let page_end = align_up_page(vaddr_end).ok_or(ElfError::SegmentOverflow)?;
        if page_start < USER_MIN_VADDR || page_end > USER_MAX_VADDR || page_end <= page_start {
            return Err(ElfError::SegmentAddressOutOfRange);
        }

        for existing in &segments[..seg_count] {
            if page_start < existing.page_end && existing.page_start < page_end {
                return Err(ElfError::OverlappingSegments);
            }
        }

        segments[seg_count] = LoadSegment {
            vaddr: p_vaddr,
            page_start,
            page_end,
            file_offset,
            file_size,
            mem_size: p_memsz,
            flags: p_flags,
        };
        seg_count += 1;
        if page_end > max_page_end {
            max_page_end = page_end;
        }
    }

    if seg_count == 0 {
        return Err(ElfError::NoLoadSegments);
    }

    let entry_valid = segments[..seg_count].iter().any(|seg| {
        seg.executable() && e_entry >= seg.vaddr && e_entry < seg.vaddr.saturating_add(seg.mem_size)
    });
    if !entry_valid {
        return Err(ElfError::EntryNotExecutable);
    }

    Ok(ValidatedElf64 {
        entry: e_entry,
        segment_count: seg_count,
        segments,
        max_page_end,
    })
}
