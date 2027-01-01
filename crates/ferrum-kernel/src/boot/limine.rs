// SPDX-License-Identifier: GPL-2.0-or-later

//! Private Limine boot-protocol adapter.
//!
//! This is the ONLY module in `ferrum-kernel` permitted to import `limine`.
//!
//! # Pointer Trust and Safety Boundary
//!
//! The `limine` crate (v0.5.0) hides internal raw response pointers and
//! dereferences them inside safe-signature accessors (`entries()`, `modules()`,
//! `name()`, `version()`, `framebuffers()`, `file()`, `string()`, `cmdline()`). Because
//! those raw pointers are not exposed by `limine 0.5.0`, this adapter cannot
//! independently validate pointer alignment or target bounds before `limine`
//! dereferences them, nor can it defend against arbitrary corrupted or
//! adversarial bootloader pointers.
//!
//! - **Protocol guarantees and bootloader trust assumptions:** Limine places
//!   responses and associated structures in `BootloaderReclaimable` memory
//!   mapped via the HHDM. When [`limine::BaseRevision`] is valid and
//!   supported and `Request::get_response()` returns `Some(&Response)`, the
//!   bootloader is trusted to provide aligned, mapped, bounded response arrays
//!   and valid NUL-terminated UTF-8/ASCII strings for `BootloaderInfo` (note
//!   that `limine 0.5.0`'s `BootloaderInfoResponse::name()`/`version()` call
//!   `.to_str().unwrap()`, which panics on non-UTF-8 bytes).
//! - **Adapter-verified properties:** Base-revision gate before any response
//!   access, mandatory response presence, capacity bounds, checked range
//!   arithmetic, CPUID `0x8000_0008` physical-address width, ELF64 `PT_LOAD`
//!   kernel image extent derivation, fail-closed HHDM conversion, module name
//!   and command-line bounds, reservation overlays, post-normalization ownership
//!   reconciliation, and all-or-nothing [`BootContract`] validation.

use limine::BaseRevision;
use limine::memory_map::EntryType;
use limine::request::{
    BootloaderInfoRequest, ExecutableAddressRequest, ExecutableCmdlineRequest,
    ExecutableFileRequest, FramebufferRequest, HhdmRequest, MemoryMapRequest, ModuleRequest,
    RequestsEndMarker, RequestsStartMarker, RsdpRequest,
};

use super::contract::{
    BOOT_CONTRACT, BootContract, BootContractSlot, BootDiagnostic, BootError, BootFeatures,
    BoundedBytes, CapacityKind, ContractVersion, FirmwareLocator, FirmwareLocatorKind,
    FramebufferInfo, KernelImageInfo, MAX_CMDLINE_BYTES, MAX_RAW_MEMORY_MAP_ENTRIES,
    MAX_RESERVATION_RECORDS, PhysAddrWidth, PhysRange, probe_phys_addr_width,
};
#[cfg(test)]
use super::contract::{BootloaderInfo, BoundedDiagnostics};
use super::memory_map::{
    MemoryClass, RawMemoryRegion, ReservationKind, ReservationOverlay, normalize_memory_map_into,
};
use super::ownership::{ConsumerId, OwnerClass, OwnershipRecord, ResourceKind};

const MAX_KERNEL_ELF_FILE_BYTES: u64 = 64 * 1024 * 1024;
const ELF64_HEADER_SIZE: usize = 64;
const ELF64_PHDR_MIN_SIZE: usize = 56;
const ELF64_MAX_PHDRS: usize = 64;
const EV_CURRENT_U8: u8 = 1;
const EV_CURRENT_U32: u32 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
/// Limine Base Revision 4+ memory-map type for bootloader-mapped reserved memory.
/// `limine 0.5.0` does not expose `EntryType::RESERVED_MAPPED` as a constant.
const LIMINE_MEMMAP_RESERVED_MAPPED: u64 = 8;

#[used]
#[unsafe(link_section = ".requests_start_marker")]
static _REQUESTS_START: RequestsStartMarker = RequestsStartMarker::new();

#[used]
#[unsafe(link_section = ".requests")]
static BASE_REVISION: BaseRevision = BaseRevision::new();

#[used]
#[unsafe(link_section = ".requests")]
static BOOTLOADER_INFO_REQUEST: BootloaderInfoRequest = BootloaderInfoRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static MEMORY_MAP_REQUEST: MemoryMapRequest = MemoryMapRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static EXECUTABLE_ADDRESS_REQUEST: ExecutableAddressRequest = ExecutableAddressRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static EXECUTABLE_FILE_REQUEST: ExecutableFileRequest = ExecutableFileRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static MODULE_REQUEST: ModuleRequest = ModuleRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static FRAMEBUFFER_REQUEST: FramebufferRequest = FramebufferRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static RSDP_REQUEST: RsdpRequest = RsdpRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static CMDLINE_REQUEST: ExecutableCmdlineRequest = ExecutableCmdlineRequest::new();

#[used]
#[unsafe(link_section = ".requests")]
static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();

#[used]
#[unsafe(link_section = ".requests_end_marker")]
static _REQUESTS_END: RequestsEndMarker = RequestsEndMarker::new();

#[derive(Clone, Copy)]
pub(crate) struct RawLimineMemEntry {
    pub base: u64,
    pub length: u64,
    pub entry_type: EntryType,
}

#[derive(Clone, Copy)]
pub(crate) struct RawLimineModule<'a> {
    pub name: &'a [u8],
    pub virt_addr: u64,
    pub size: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct RawLimineFramebuffer {
    pub virt_addr: u64,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
}

#[derive(Clone, Copy)]
pub(crate) enum KernelExtentInput<'a> {
    ElfBytes(&'a [u8]),
    #[cfg(test)]
    LinkerExtent(u64),
}

#[derive(Clone, Copy)]
pub(crate) struct RawLimineInput<'a> {
    pub base_revision_supported: bool,
    pub base_revision_valid: bool,
    pub protocol_revision: u64,
    pub bootloader_name: Option<&'a [u8]>,
    pub bootloader_version: Option<&'a [u8]>,
    pub hhdm_offset: Option<u64>,
    pub kernel_phys_base: Option<u64>,
    pub kernel_virt_base: Option<u64>,
    pub kernel_extent: Option<KernelExtentInput<'a>>,
    pub memmap: Option<&'a [RawLimineMemEntry]>,
    pub modules: Option<&'a [RawLimineModule<'a>]>,
    pub framebuffer: Option<RawLimineFramebuffer>,
    pub rsdp_addr: Option<u64>,
    pub cmdline: Option<&'a [u8]>,
    pub contract_phys_range: Option<PhysRange>,
}

pub(crate) fn validate_base_revision(supported: bool, valid: bool) -> Result<(), BootError> {
    if !supported || !valid {
        Err(BootError::UnsupportedProtocolRevision)
    } else {
        Ok(())
    }
}

/// Testable revision gate: rejects unsupported/invalid revisions before
/// invoking `read_responses`.
pub(crate) fn gate_and_read_limine<'a, F>(
    supported: bool,
    valid: bool,
    read_responses: F,
) -> Result<RawLimineInput<'a>, BootError>
where
    F: FnOnce() -> Result<RawLimineInput<'a>, BootError>,
{
    validate_base_revision(supported, valid)?;
    read_responses()
}

/// Derives the loaded Kernel in-memory extent (`max(p_vaddr + p_memsz) - min(p_vaddr)`)
/// from ELF64 `PT_LOAD` program headers, including `.bss`.
///
/// Limine guarantees that the loaded executable is physically contiguous and
/// mapped with a uniform virtual-to-physical offset anchored at
/// `ExecutableAddressResponse::{physical_base, virtual_base}`. Therefore, the
/// virtual `PT_LOAD` span equals the physical image span without requiring
/// `p_paddr == p_vaddr`.
///
/// Fails closed if `elf` is not a valid little-endian x86_64 ELF64
/// `ET_EXEC`/`ET_DYN` image with valid `PT_LOAD` segments; never falls back
/// to file size.
pub(crate) fn derive_elf64_loaded_image_size(elf: &[u8]) -> Result<u64, BootError> {
    if elf.len() < ELF64_HEADER_SIZE {
        return Err(BootError::MalformedResponse("kernel elf header"));
    }
    if elf[0..4] != *b"\x7fELF" || elf[4] != 2 || elf[5] != 1 || elf[6] != EV_CURRENT_U8 {
        return Err(BootError::MalformedResponse("kernel elf ident"));
    }

    let e_type = u16::from_le_bytes(elf[16..18].try_into().unwrap());
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(BootError::MalformedResponse("kernel elf type"));
    }
    let e_machine = u16::from_le_bytes(elf[18..20].try_into().unwrap());
    if e_machine != EM_X86_64 {
        return Err(BootError::MalformedResponse("kernel elf machine"));
    }
    let e_version = u32::from_le_bytes(elf[20..24].try_into().unwrap());
    if e_version != EV_CURRENT_U32 {
        return Err(BootError::MalformedResponse("kernel elf version"));
    }

    let e_phoff = u64::from_le_bytes(elf[32..40].try_into().unwrap());
    let e_ehsize = u16::from_le_bytes(elf[52..54].try_into().unwrap()) as usize;
    let e_phentsize = u16::from_le_bytes(elf[54..56].try_into().unwrap()) as usize;
    let e_phnum = u16::from_le_bytes(elf[56..58].try_into().unwrap()) as usize;

    if e_ehsize != ELF64_HEADER_SIZE {
        return Err(BootError::MalformedResponse("kernel elf ehsize"));
    }
    if e_phentsize < ELF64_PHDR_MIN_SIZE || e_phnum == 0 || e_phnum > ELF64_MAX_PHDRS {
        return Err(BootError::MalformedResponse("kernel elf phdr table"));
    }

    let phoff = usize::try_from(e_phoff).map_err(|_| BootError::ArithmeticOverflow)?;
    if phoff < ELF64_HEADER_SIZE {
        return Err(BootError::MalformedResponse("kernel elf phoff"));
    }
    let table_bytes = e_phnum
        .checked_mul(e_phentsize)
        .ok_or(BootError::ArithmeticOverflow)?;
    let table_end = phoff
        .checked_add(table_bytes)
        .ok_or(BootError::ArithmeticOverflow)?;
    if table_end > elf.len() {
        return Err(BootError::MalformedResponse("kernel elf phdr bounds"));
    }

    let file_len_u64 = elf.len() as u64;
    let mut min_vaddr = u64::MAX;
    let mut max_vaddr_end = 0u64;
    let mut found_load = false;

    for i in 0..e_phnum {
        let off = phoff + i * e_phentsize;
        let ph = &elf[off..off + ELF64_PHDR_MIN_SIZE];
        let p_type = u32::from_le_bytes(ph[0..4].try_into().unwrap());
        if p_type != PT_LOAD {
            continue;
        }
        let p_offset = u64::from_le_bytes(ph[8..16].try_into().unwrap());
        let p_vaddr = u64::from_le_bytes(ph[16..24].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(ph[32..40].try_into().unwrap());
        let p_memsz = u64::from_le_bytes(ph[40..48].try_into().unwrap());

        if p_filesz > p_memsz {
            return Err(BootError::MalformedResponse("kernel elf p_filesz"));
        }
        let file_end = p_offset
            .checked_add(p_filesz)
            .ok_or(BootError::ArithmeticOverflow)?;
        if file_end > file_len_u64 {
            return Err(BootError::MalformedResponse("kernel elf file bounds"));
        }
        if p_memsz == 0 {
            continue;
        }
        let seg_end = p_vaddr
            .checked_add(p_memsz)
            .ok_or(BootError::ArithmeticOverflow)?;
        if p_vaddr < min_vaddr {
            min_vaddr = p_vaddr;
        }
        if seg_end > max_vaddr_end {
            max_vaddr_end = seg_end;
        }
        found_load = true;
    }

    if !found_load || max_vaddr_end <= min_vaddr {
        return Err(BootError::MalformedResponse("kernel elf pt_load"));
    }
    Ok(max_vaddr_end - min_vaddr)
}

pub(crate) fn map_entry_type(entry_type: EntryType, protocol_revision: u64) -> MemoryClass {
    const {
        assert!(core::mem::size_of::<EntryType>() == core::mem::size_of::<u64>());
    }
    // SAFETY: `limine::memory_map::EntryType` is `#[repr(transparent)]` over `u64`.
    let raw: u64 = unsafe { core::mem::transmute(entry_type) };

    if entry_type == EntryType::USABLE {
        MemoryClass::Usable
    } else if entry_type == EntryType::BOOTLOADER_RECLAIMABLE {
        MemoryClass::BootloaderReclaimable
    } else if entry_type == EntryType::ACPI_RECLAIMABLE {
        MemoryClass::FirmwareReclaimable
    } else if entry_type == EntryType::RESERVED
        || entry_type == EntryType::ACPI_NVS
        || entry_type == EntryType::EXECUTABLE_AND_MODULES
        || (raw == LIMINE_MEMMAP_RESERVED_MAPPED && protocol_revision >= 4)
    {
        MemoryClass::Reserved
    } else if entry_type == EntryType::FRAMEBUFFER {
        MemoryClass::Device
    } else if entry_type == EntryType::BAD_MEMORY {
        MemoryClass::Unusable
    } else {
        MemoryClass::Unknown
    }
}

/// Converts an HHDM virtual pointer to a physical address; fails closed if the
/// HHDM offset is absent or the address is below the HHDM base.
pub(crate) fn hhdm_virt_to_phys(
    virt_addr: u64,
    hhdm_offset: Option<u64>,
) -> Result<u64, BootError> {
    let offset = hhdm_offset.ok_or(BootError::MissingMandatoryData("hhdm offset"))?;
    virt_addr.checked_sub(offset).ok_or(BootError::InvalidRange)
}

/// Validates and converts a [`RawLimineInput`] directly into `out`, avoiding
/// multi-copy stack frames for [`BootContract`], [`NormalizedMemoryMap`], and
/// [`OwnershipInventory`].
pub(crate) fn adapt_limine_input_into(
    input: &RawLimineInput<'_>,
    phys_width: PhysAddrWidth,
    out: &mut BootContract,
) -> Result<(), BootError> {
    validate_base_revision(input.base_revision_supported, input.base_revision_valid)?;

    let bl_name_bytes = input
        .bootloader_name
        .ok_or(BootError::MissingMandatoryData("bootloader name"))?;
    let bl_ver_bytes = input
        .bootloader_version
        .ok_or(BootError::MissingMandatoryData("bootloader version"))?;
    out.version = ContractVersion::CURRENT;
    out.phys_addr_width = phys_width;
    out.bootloader
        .name
        .write_from_slice(bl_name_bytes, CapacityKind::BootloaderName)?;
    out.bootloader
        .version
        .write_from_slice(bl_ver_bytes, CapacityKind::BootloaderVersion)?;
    out.bootloader.protocol_revision = input.protocol_revision;
    out.hhdm_offset = input.hhdm_offset;

    let k_phys = input
        .kernel_phys_base
        .ok_or(BootError::MissingMandatoryData("kernel physical base"))?;
    let k_virt = input
        .kernel_virt_base
        .ok_or(BootError::MissingMandatoryData("kernel virtual base"))?;
    let k_size = match input
        .kernel_extent
        .ok_or(BootError::MissingMandatoryData("kernel image extent"))?
    {
        KernelExtentInput::ElfBytes(bytes) => derive_elf64_loaded_image_size(bytes)?,
        #[cfg(test)]
        KernelExtentInput::LinkerExtent(size) => size,
    };
    let kernel_range = PhysRange::from_base_len(k_phys, k_size, phys_width)?;
    out.kernel_image = KernelImageInfo {
        phys_range: kernel_range,
        virtual_base: k_virt,
    };

    let raw_entries = input
        .memmap
        .ok_or(BootError::MissingMandatoryData("memory map"))?;
    if raw_entries.len() > MAX_RAW_MEMORY_MAP_ENTRIES {
        return Err(BootError::CapacityOverflow(CapacityKind::RawMemoryMap));
    }

    let mut raw_buf = [RawMemoryRegion {
        range: kernel_range,
        class: MemoryClass::Reserved,
    }; MAX_RAW_MEMORY_MAP_ENTRIES];
    let mut raw_len = 0usize;

    let mut overlays = [ReservationOverlay {
        range: kernel_range,
        kind: ReservationKind::KernelImage,
    }; MAX_RESERVATION_RECORDS];
    let mut ov_len = 0usize;
    let mut push_overlay = |range: PhysRange, kind: ReservationKind| -> Result<(), BootError> {
        if ov_len >= MAX_RESERVATION_RECORDS {
            return Err(BootError::CapacityOverflow(
                CapacityKind::ReservationRecords,
            ));
        }
        overlays[ov_len] = ReservationOverlay { range, kind };
        ov_len += 1;
        Ok(())
    };

    // Always reserve and track the complete loaded Kernel image.
    push_overlay(kernel_range, ReservationKind::KernelImage)?;
    out.ownership.push(OwnershipRecord::new(
        ResourceKind::KernelImage,
        Some(kernel_range),
        OwnerClass::KernelPermanent,
        ConsumerId::KernelInit as u32,
        false,
    )?)?;

    if let Some(contract_range) = input.contract_phys_range {
        push_overlay(contract_range, ReservationKind::BootContractStorage)?;
        out.ownership.push(OwnershipRecord::new(
            ResourceKind::BootContract,
            Some(contract_range),
            OwnerClass::KernelPermanent,
            ConsumerId::BootContractReader as u32,
            true,
        )?)?;
    }

    for entry in raw_entries {
        let range = PhysRange::from_base_len(entry.base, entry.length, phys_width)?;
        let class = map_entry_type(entry.entry_type, input.protocol_revision);
        raw_buf[raw_len] = RawMemoryRegion { range, class };
        raw_len += 1;

        if matches!(class, MemoryClass::Unknown) {
            push_overlay(range, ReservationKind::UncertainOwnership)?;
            out.diagnostics
                .push(BootDiagnostic::UncertainOwnershipReserved);
        }
    }

    let mut features = BootFeatures::empty();
    if input.hhdm_offset.is_some() {
        features = features.union(BootFeatures::HHDM);
    }

    // Modules (optional; addresses require validated HHDM offset).
    if let Some(mods) = input.modules {
        if !mods.is_empty() {
            features = features.union(BootFeatures::MODULES);
        }
        for m in mods {
            let phys_base = hhdm_virt_to_phys(m.virt_addr, input.hhdm_offset)?;
            let range = PhysRange::from_base_len(phys_base, m.size, phys_width)?;
            let slot = out.modules.push_empty()?;
            slot.name
                .write_from_slice(m.name, CapacityKind::ModuleName)?;
            slot.phys_range = range;
            push_overlay(range, ReservationKind::BootModule)?;
            out.ownership.push(OwnershipRecord::new(
                ResourceKind::BootModule,
                Some(range),
                OwnerClass::KernelPermanent,
                ConsumerId::ModuleLoader as u32,
                false,
            )?)?;
        }
    }

    // Framebuffer (optional; invalid descriptors disable GOP locally without failing boot).
    if let Some(fb) = &input.framebuffer {
        let fb_range_opt = if fb.width == 0 || fb.height == 0 || fb.pitch == 0 || fb.bpp == 0 {
            None
        } else {
            fb.height.checked_mul(fb.pitch).and_then(|fb_size| {
                let fb_phys = hhdm_virt_to_phys(fb.virt_addr, input.hhdm_offset).ok()?;
                PhysRange::from_base_len(fb_phys, fb_size, phys_width).ok()
            })
        };
        if let Some(fb_range) = fb_range_opt {
            out.framebuffer = Some(FramebufferInfo {
                phys_range: fb_range,
                width: fb.width,
                height: fb.height,
                pitch: fb.pitch,
                bpp: fb.bpp,
                memory_model: fb.memory_model,
                red_mask_size: fb.red_mask_size,
                red_mask_shift: fb.red_mask_shift,
                green_mask_size: fb.green_mask_size,
                green_mask_shift: fb.green_mask_shift,
                blue_mask_size: fb.blue_mask_size,
                blue_mask_shift: fb.blue_mask_shift,
            });
            features = features.union(BootFeatures::FRAMEBUFFER);
            // Reserve the full 4 KiB-page-aligned envelope so trailing partial pages cannot
            // enter ordinary PMM Free allocation; fall back to exact `fb_range` if rounding up
            // exceeds `phys_width`.
            let aligned_start = fb_range.start() & !0xFFF;
            let reserve_range = fb_range
                .end()
                .checked_add(0xFFF)
                .map(|v| v & !0xFFF)
                .and_then(|aligned_end| PhysRange::new(aligned_start, aligned_end, phys_width).ok())
                .unwrap_or(fb_range);
            push_overlay(reserve_range, ReservationKind::FramebufferMmio)?;
            out.ownership.push(OwnershipRecord::new(
                ResourceKind::Framebuffer,
                Some(fb_range),
                OwnerClass::DeviceOwned,
                ConsumerId::EarlyConsole as u32,
                false,
            )?)?;
        } else {
            out.diagnostics
                .push(BootDiagnostic::FramebufferOmittedInvalid);
        }
    }

    // Firmware RSDP locator (Limine rev 3: physical; rev 0..=2 and rev >= 4: HHDM virtual).
    if let Some(rsdp_raw) = input.rsdp_addr {
        let rsdp_phys = if input.protocol_revision == 3 {
            rsdp_raw
        } else {
            hhdm_virt_to_phys(rsdp_raw, input.hhdm_offset)?
        };
        let rsdp_range = PhysRange::from_base_len(rsdp_phys, 36, phys_width)?;
        out.firmware = Some(FirmwareLocator {
            kind: FirmwareLocatorKind::AcpiRsdp,
            phys_addr: rsdp_phys,
        });
        features = features.union(BootFeatures::FIRMWARE_RSDP);
        push_overlay(rsdp_range, ReservationKind::FirmwareReference)?;
        out.ownership.push(OwnershipRecord::new(
            ResourceKind::FirmwareTable,
            Some(rsdp_range),
            OwnerClass::FirmwareRetained,
            ConsumerId::PlatformAcpi as u32,
            false,
        )?)?;
    }

    // Command line (optional; oversized omits with bounded diagnostic).
    if let Some(bytes) = input.cmdline {
        if bytes.len() > MAX_CMDLINE_BYTES {
            out.diagnostics
                .push(BootDiagnostic::CmdlineOmittedOversized);
        } else {
            features = features.union(BootFeatures::CMDLINE);
            out.cmdline = Some(BoundedBytes::empty());
            if let Some(cmd_buf) = out.cmdline.as_mut() {
                cmd_buf.write_from_slice(bytes, CapacityKind::BootloaderName)?;
            }
        }
    }

    out.features = features;

    normalize_memory_map_into(
        &raw_buf[..raw_len],
        &overlays[..ov_len],
        phys_width,
        &mut out.diagnostics,
        &mut out.memory_map,
    )?;

    // Reconcile reclaimable, firmware, and uncertain ownership strictly against
    // the finalized normalized memory map so overlaid/conflicting subranges can
    // never become release-eligible.
    for i in 0..out.memory_map.len() {
        let region = out
            .memory_map
            .get(i)
            .ok_or(BootError::MalformedResponse("normalized region"))?;
        match region.class {
            MemoryClass::BootloaderReclaimable => {
                out.ownership.push(OwnershipRecord::new(
                    ResourceKind::BootloaderData,
                    Some(region.range),
                    OwnerClass::BootloaderReclaimable,
                    (ConsumerId::KernelInit as u32) | (ConsumerId::PmmInit as u32),
                    false,
                )?)?;
            }
            MemoryClass::FirmwareReclaimable => {
                out.ownership.push(OwnershipRecord::new(
                    ResourceKind::FirmwareTable,
                    Some(region.range),
                    OwnerClass::FirmwareRetained,
                    ConsumerId::PlatformAcpi as u32,
                    false,
                )?)?;
            }
            MemoryClass::Unknown => {
                out.ownership.push(OwnershipRecord::new(
                    ResourceKind::UnknownResource,
                    Some(region.range),
                    OwnerClass::Uncertain,
                    ConsumerId::KernelInit as u32,
                    false,
                )?)?;
            }
            _ => {}
        }
    }

    Ok(())
}

/// Host-test convenience wrapper returning an owned [`BootContract`].
#[cfg(test)]
pub(crate) fn adapt_limine_input(
    input: &RawLimineInput<'_>,
    phys_width: PhysAddrWidth,
) -> Result<BootContract, BootError> {
    let mut out = BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: phys_width,
        features: BootFeatures::empty(),
        bootloader: BootloaderInfo {
            name: BoundedBytes::empty(),
            version: BoundedBytes::empty(),
            protocol_revision: 0,
        },
        hhdm_offset: None,
        kernel_image: KernelImageInfo {
            phys_range: PhysRange::new(0, 1, phys_width)?,
            virtual_base: 0,
        },
        memory_map: super::memory_map::NormalizedMemoryMap::new(),
        modules: super::contract::BootModuleList::new(),
        framebuffer: None,
        firmware: None,
        cmdline: None,
        ownership: super::ownership::OwnershipInventory::new(),
        diagnostics: BoundedDiagnostics::new(),
    };
    adapt_limine_input_into(input, phys_width, &mut out)?;
    out.validate()?;
    Ok(out)
}

/// Reads live Limine requests, validates, normalizes, and publishes the global
/// immutable [`BootContract`].
pub fn publish_from_limine_requests(
    contract_phys_range: Option<PhysRange>,
) -> Result<&'static BootContract, BootError> {
    publish_into_slot_from_limine_requests(&BOOT_CONTRACT, contract_phys_range)
}

fn publish_into_slot_from_limine_requests(
    slot: &BootContractSlot,
    contract_phys_range: Option<PhysRange>,
) -> Result<&BootContract, BootError> {
    let phys_width = probe_phys_addr_width()?;
    let supported = BASE_REVISION.is_supported();
    let valid = BASE_REVISION.is_valid();

    slot.publish_with(|out| {
        let mut mem_buf = [RawLimineMemEntry {
            base: 0,
            length: 0,
            entry_type: EntryType::RESERVED,
        }; MAX_RAW_MEMORY_MAP_ENTRIES];
        let mut mod_slice_buf = [const {
            RawLimineModule {
                name: &[],
                virt_addr: 0,
                size: 0,
            }
        }; super::contract::MAX_BOOT_MODULES];

        let input = gate_and_read_limine(supported, valid, || {
            let protocol_revision = BASE_REVISION
                .loaded_revision()
                .ok_or(BootError::UnsupportedProtocolRevision)?;
            let hhdm_offset = HHDM_REQUEST.get_response().map(|r| r.offset());

            let bl_info = BOOTLOADER_INFO_REQUEST
                .get_response()
                .ok_or(BootError::MissingMandatoryData("bootloader info"))?;
            let memmap_resp = MEMORY_MAP_REQUEST
                .get_response()
                .ok_or(BootError::MissingMandatoryData("memory map"))?;
            let exec_addr = EXECUTABLE_ADDRESS_REQUEST
                .get_response()
                .ok_or(BootError::MissingMandatoryData("executable address"))?;
            let exec_file = EXECUTABLE_FILE_REQUEST
                .get_response()
                .ok_or(BootError::MissingMandatoryData("executable file"))?;

            let raw_entries_slice = memmap_resp.entries();
            if raw_entries_slice.len() > MAX_RAW_MEMORY_MAP_ENTRIES {
                return Err(BootError::CapacityOverflow(CapacityKind::RawMemoryMap));
            }
            for (dst, src) in mem_buf.iter_mut().zip(raw_entries_slice.iter()) {
                *dst = RawLimineMemEntry {
                    base: src.base,
                    length: src.length,
                    entry_type: src.entry_type,
                };
            }

            let mut mod_len = 0usize;
            let mut has_modules = false;
            if let Some(mod_resp) = MODULE_REQUEST.get_response() {
                has_modules = true;
                let mods = mod_resp.modules();
                if mods.len() > super::contract::MAX_BOOT_MODULES {
                    return Err(BootError::CapacityOverflow(CapacityKind::BootModules));
                }
                for m in mods {
                    mod_slice_buf[mod_len] = RawLimineModule {
                        name: m.path().to_bytes(),
                        virt_addr: m.addr() as u64,
                        size: m.size(),
                    };
                    mod_len += 1;
                }
            }

            let framebuffer = FRAMEBUFFER_REQUEST.get_response().and_then(|r| {
                r.framebuffers().next().map(|fb| RawLimineFramebuffer {
                    virt_addr: fb.addr() as u64,
                    width: fb.width(),
                    height: fb.height(),
                    pitch: fb.pitch(),
                    bpp: fb.bpp(),
                    memory_model: if fb.memory_model() == ::limine::framebuffer::MemoryModel::RGB {
                        1
                    } else {
                        0
                    },
                    red_mask_size: fb.red_mask_size(),
                    red_mask_shift: fb.red_mask_shift(),
                    green_mask_size: fb.green_mask_size(),
                    green_mask_shift: fb.green_mask_shift(),
                    blue_mask_size: fb.blue_mask_size(),
                    blue_mask_shift: fb.blue_mask_shift(),
                })
            });

            let k_file = exec_file.file();
            let k_file_ptr = k_file.addr() as *const u8;
            let k_file_size = k_file.size();
            if k_file_ptr.is_null()
                || k_file_size < ELF64_HEADER_SIZE as u64
                || k_file_size > MAX_KERNEL_ELF_FILE_BYTES
            {
                return Err(BootError::MalformedResponse("kernel executable file"));
            }
            // SAFETY: Limine ExecutableFileResponse places the loaded executable
            // file in mapped BootloaderReclaimable memory of `k_file_size` bytes.
            let k_elf_bytes =
                unsafe { core::slice::from_raw_parts(k_file_ptr, k_file_size as usize) };

            Ok(RawLimineInput {
                base_revision_supported: supported,
                base_revision_valid: valid,
                protocol_revision,
                bootloader_name: Some(bl_info.name().as_bytes()),
                bootloader_version: Some(bl_info.version().as_bytes()),
                hhdm_offset,
                kernel_phys_base: Some(exec_addr.physical_base()),
                kernel_virt_base: Some(exec_addr.virtual_base()),
                kernel_extent: Some(KernelExtentInput::ElfBytes(k_elf_bytes)),
                memmap: Some(&mem_buf[..raw_entries_slice.len()]),
                modules: if has_modules {
                    Some(&mod_slice_buf[..mod_len])
                } else {
                    None
                },
                framebuffer,
                rsdp_addr: RSDP_REQUEST.get_response().map(|r| r.address() as u64),
                cmdline: CMDLINE_REQUEST
                    .get_response()
                    .map(|r| r.cmdline().to_bytes())
                    .or_else(|| {
                        let bytes = k_file.string().to_bytes();
                        if bytes.is_empty() { None } else { Some(bytes) }
                    }),
                contract_phys_range,
            })
        })?;

        adapt_limine_input_into(&input, phys_width, out)
    })
}
