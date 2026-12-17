// SPDX-License-Identifier: GPL-2.0-or-later

//! Private Limine boot-protocol adapter.
//!
//! This is the ONLY module in `ferrum-kernel` permitted to import `limine`.
//!
//! # Pointer Trust and Safety Boundary
//!
//! The `limine` crate (v0.5.0) exposes response structures whose internal raw
//! pointers (`entries`, `modules`, `framebuffers`, `name`, `version`, `cmdline`,
//! `file`) are private and dereferenced inside `limine`'s accessor methods
//! (`entries()`, `modules()`, `name()`, `version()`, `framebuffers()`, `file()`,
//! `cmdline()`).
//!
//! Consequently:
//! - **Trusted from bootloader:** If [`limine::BaseRevision`] is valid and
//!   supported and a `Request::get_response()` returns `Some(&Response)`, the
//!   bootloader is trusted to have populated aligned, mapped (HHDM), and
//!   NUL-terminated/bounded response targets.
//! - **Validated by this adapter:** Protocol revision validity, presence of
//!   mandatory responses, entry/module count bounds, checked physical-range
//!   arithmetic, physical-address width (`probe_phys_addr_width()`), module
//!   name bounds, command-line bounds, reservation overlays, and all-or-nothing
//!   [`BootContract`] validation before publication.

use limine::BaseRevision;
use limine::memory_map::EntryType;
use limine::request::{
    BootloaderInfoRequest, ExecutableAddressRequest, ExecutableCmdlineRequest,
    ExecutableFileRequest, FramebufferRequest, HhdmRequest, MemoryMapRequest, ModuleRequest,
    RequestsEndMarker, RequestsStartMarker, RsdpRequest,
};

use super::contract::{
    BOOT_CONTRACT, BootContract, BootContractSlot, BootDiagnostic, BootError, BootFeatures,
    BootModule, BootModuleList, BootloaderInfo, BoundedBytes, BoundedDiagnostics, CapacityKind,
    ContractVersion, FirmwareLocator, FirmwareLocatorKind, FramebufferInfo, KernelImageInfo,
    MAX_CMDLINE_BYTES, MAX_RAW_MEMORY_MAP_ENTRIES, MAX_RESERVATION_RECORDS, PhysAddrWidth,
    PhysRange, probe_phys_addr_width,
};
use super::memory_map::{
    MemoryClass, RawMemoryRegion, ReservationKind, ReservationOverlay, normalize_memory_map,
};
use super::ownership::{ConsumerId, OwnerClass, OwnershipInventory, OwnershipRecord, ResourceKind};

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

/// Raw Limine memory-map entry view decoupled from `limine::memory_map::Entry`
/// pointer indirection for host testing.
#[derive(Clone, Copy)]
pub(crate) struct RawLimineMemEntry {
    pub base: u64,
    pub length: u64,
    pub entry_type: EntryType,
}

pub(crate) struct RawLimineModule<'a> {
    pub name: &'a [u8],
    pub phys_base: u64,
    pub size: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct RawLimineFramebuffer {
    pub virt_or_phys_addr: u64,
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
pub(crate) struct RawLimineInput<'a> {
    pub base_revision_supported: bool,
    pub base_revision_valid: bool,
    pub protocol_revision: u64,
    pub bootloader_name: Option<&'a [u8]>,
    pub bootloader_version: Option<&'a [u8]>,
    pub hhdm_offset: Option<u64>,
    pub kernel_phys_base: Option<u64>,
    pub kernel_virt_base: Option<u64>,
    pub kernel_size: Option<u64>,
    pub memmap: Option<&'a [RawLimineMemEntry]>,
    pub modules: Option<&'a [RawLimineModule<'a>]>,
    pub framebuffer: Option<RawLimineFramebuffer>,
    pub rsdp_addr: Option<u64>,
    pub cmdline: Option<&'a [u8]>,
    pub contract_phys_range: Option<PhysRange>,
}

pub(crate) fn map_entry_type(entry_type: EntryType) -> MemoryClass {
    if entry_type == EntryType::USABLE {
        MemoryClass::Usable
    } else if entry_type == EntryType::BOOTLOADER_RECLAIMABLE {
        MemoryClass::BootloaderReclaimable
    } else if entry_type == EntryType::ACPI_RECLAIMABLE {
        MemoryClass::FirmwareReclaimable
    } else if entry_type == EntryType::RESERVED
        || entry_type == EntryType::ACPI_NVS
        || entry_type == EntryType::EXECUTABLE_AND_MODULES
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

fn virt_to_phys_if_hhdm(addr: u64, hhdm_offset: Option<u64>) -> Option<u64> {
    if let Some(offset) = hhdm_offset
        && addr >= offset
    {
        return Some(addr - offset);
    }
    None
}

/// Validates and converts a [`RawLimineInput`] into a normalized [`BootContract`].
pub(crate) fn adapt_limine_input(
    input: &RawLimineInput<'_>,
    phys_width: PhysAddrWidth,
) -> Result<BootContract, BootError> {
    if !input.base_revision_supported || !input.base_revision_valid {
        return Err(BootError::UnsupportedProtocolRevision);
    }

    let bl_name_bytes = input
        .bootloader_name
        .ok_or(BootError::MissingMandatoryData("bootloader name"))?;
    let bl_ver_bytes = input
        .bootloader_version
        .ok_or(BootError::MissingMandatoryData("bootloader version"))?;
    let bootloader = BootloaderInfo {
        name: BoundedBytes::try_from_slice(bl_name_bytes, CapacityKind::BootloaderName)?,
        version: BoundedBytes::try_from_slice(bl_ver_bytes, CapacityKind::BootloaderVersion)?,
        protocol_revision: input.protocol_revision,
    };

    let k_phys = input
        .kernel_phys_base
        .ok_or(BootError::MissingMandatoryData("kernel physical base"))?;
    let k_virt = input
        .kernel_virt_base
        .ok_or(BootError::MissingMandatoryData("kernel virtual base"))?;
    let k_size = input
        .kernel_size
        .ok_or(BootError::MissingMandatoryData("kernel image size"))?;
    let kernel_range = PhysRange::from_base_len(k_phys, k_size, phys_width)?;
    let kernel_image = KernelImageInfo {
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

    let mut ownership = OwnershipInventory::new();
    let mut diagnostics = BoundedDiagnostics::new();

    // Always reserve and track the Kernel image.
    push_overlay(kernel_range, ReservationKind::KernelImage)?;
    ownership.push(OwnershipRecord::new(
        ResourceKind::KernelImage,
        Some(kernel_range),
        OwnerClass::KernelPermanent,
        ConsumerId::KernelInit as u32,
        false,
    )?)?;

    if let Some(contract_range) = input.contract_phys_range {
        push_overlay(contract_range, ReservationKind::BootContractStorage)?;
        ownership.push(OwnershipRecord::new(
            ResourceKind::BootContract,
            Some(contract_range),
            OwnerClass::KernelPermanent,
            ConsumerId::BootContractReader as u32,
            true,
        )?)?;
    }

    for entry in raw_entries {
        let range = PhysRange::from_base_len(entry.base, entry.length, phys_width)?;
        let class = map_entry_type(entry.entry_type);
        raw_buf[raw_len] = RawMemoryRegion { range, class };
        raw_len += 1;

        if matches!(class, MemoryClass::BootloaderReclaimable) {
            ownership.push(OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(range),
                OwnerClass::BootloaderReclaimable,
                (ConsumerId::KernelInit as u32) | (ConsumerId::PmmInit as u32),
                false,
            )?)?;
        } else if matches!(class, MemoryClass::Unknown) {
            push_overlay(range, ReservationKind::UncertainOwnership)?;
            ownership.push(OwnershipRecord::new(
                ResourceKind::UnknownResource,
                Some(range),
                OwnerClass::Uncertain,
                ConsumerId::KernelInit as u32,
                false,
            )?)?;
            diagnostics.push(BootDiagnostic::UncertainOwnershipReserved);
        }
    }

    let mut features = BootFeatures::empty();
    if input.hhdm_offset.is_some() {
        features = features.union(BootFeatures::HHDM);
    }

    // Modules (optional).
    let mut modules = BootModuleList::new();
    if let Some(mods) = input.modules {
        if !mods.is_empty() {
            features = features.union(BootFeatures::MODULES);
        }
        for m in mods {
            let name = BoundedBytes::try_from_slice(m.name, CapacityKind::ModuleName)?;
            let range = PhysRange::from_base_len(m.phys_base, m.size, phys_width)?;
            modules.push(BootModule {
                name,
                phys_range: range,
            })?;
            push_overlay(range, ReservationKind::BootModule)?;
            ownership.push(OwnershipRecord::new(
                ResourceKind::BootModule,
                Some(range),
                OwnerClass::KernelPermanent,
                ConsumerId::ModuleLoader as u32,
                false,
            )?)?;
        }
    }

    // Framebuffer (optional, no mapping implied).
    let mut framebuffer = None;
    if let Some(fb) = &input.framebuffer {
        let fb_size = fb
            .height
            .checked_mul(fb.pitch)
            .ok_or(BootError::ArithmeticOverflow)?;
        let fb_phys = virt_to_phys_if_hhdm(fb.virt_or_phys_addr, input.hhdm_offset)
            .unwrap_or(fb.virt_or_phys_addr);
        let fb_range = PhysRange::from_base_len(fb_phys, fb_size, phys_width)?;
        framebuffer = Some(FramebufferInfo {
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
        push_overlay(fb_range, ReservationKind::FramebufferMmio)?;
        ownership.push(OwnershipRecord::new(
            ResourceKind::Framebuffer,
            Some(fb_range),
            OwnerClass::DeviceOwned,
            ConsumerId::EarlyConsole as u32,
            false,
        )?)?;
    }

    // Firmware RSDP locator (optional, no parsing implied).
    let mut firmware = None;
    if let Some(rsdp_raw) = input.rsdp_addr {
        let rsdp_phys = virt_to_phys_if_hhdm(rsdp_raw, input.hhdm_offset).unwrap_or(rsdp_raw);
        let rsdp_range = PhysRange::from_base_len(rsdp_phys, 36, phys_width)?;
        firmware = Some(FirmwareLocator {
            kind: FirmwareLocatorKind::AcpiRsdp,
            phys_addr: rsdp_phys,
        });
        features = features.union(BootFeatures::FIRMWARE_RSDP);
        push_overlay(rsdp_range, ReservationKind::FirmwareReference)?;
        ownership.push(OwnershipRecord::new(
            ResourceKind::FirmwareTable,
            Some(rsdp_range),
            OwnerClass::FirmwareRetained,
            ConsumerId::PlatformAcpi as u32,
            false,
        )?)?;
    }

    // Command line (optional; oversized omits with bounded diagnostic).
    let cmdline = match input.cmdline {
        None => None,
        Some(bytes) => {
            if bytes.len() > MAX_CMDLINE_BYTES {
                diagnostics.push(BootDiagnostic::CmdlineOmittedOversized);
                None
            } else {
                features = features.union(BootFeatures::CMDLINE);
                Some(BoundedBytes::try_from_slice(
                    bytes,
                    CapacityKind::BootloaderName,
                )?)
            }
        }
    };

    let memory_map = normalize_memory_map(
        &raw_buf[..raw_len],
        &overlays[..ov_len],
        phys_width,
        &mut diagnostics,
    )?;

    let contract = BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: phys_width,
        features,
        bootloader,
        hhdm_offset: input.hhdm_offset,
        kernel_image,
        memory_map,
        modules,
        framebuffer,
        firmware,
        cmdline,
        ownership,
        diagnostics,
    };
    contract.validate()?;
    Ok(contract)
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
    let mut mem_buf = [RawLimineMemEntry {
        base: 0,
        length: 0,
        entry_type: EntryType::RESERVED,
    }; MAX_RAW_MEMORY_MAP_ENTRIES];
    for (dst, src) in mem_buf.iter_mut().zip(raw_entries_slice.iter()) {
        *dst = RawLimineMemEntry {
            base: src.base,
            length: src.length,
            entry_type: src.entry_type,
        };
    }

    let mut mod_buf: [Option<RawLimineModule<'_>>; super::contract::MAX_BOOT_MODULES] =
        [const { None }; super::contract::MAX_BOOT_MODULES];
    let mut mod_len = 0usize;
    let mut has_modules = false;
    if let Some(mod_resp) = MODULE_REQUEST.get_response() {
        has_modules = true;
        let mods = mod_resp.modules();
        if mods.len() > super::contract::MAX_BOOT_MODULES {
            return Err(BootError::CapacityOverflow(CapacityKind::BootModules));
        }
        for m in mods {
            let m_phys =
                virt_to_phys_if_hhdm(m.addr() as u64, hhdm_offset).unwrap_or(m.addr() as u64);
            mod_buf[mod_len] = Some(RawLimineModule {
                name: m.path().to_bytes(),
                phys_base: m_phys,
                size: m.size(),
            });
            mod_len += 1;
        }
    }

    let mut mod_slice_buf = [const {
        RawLimineModule {
            name: &[],
            phys_base: 0,
            size: 0,
        }
    }; super::contract::MAX_BOOT_MODULES];
    for (i, item) in mod_buf[..mod_len].iter().enumerate() {
        if let Some(m) = item {
            mod_slice_buf[i] = RawLimineModule {
                name: m.name,
                phys_base: m.phys_base,
                size: m.size,
            };
        }
    }

    let framebuffer = FRAMEBUFFER_REQUEST.get_response().and_then(|r| {
        r.framebuffers().next().map(|fb| RawLimineFramebuffer {
            virt_or_phys_addr: fb.addr() as u64,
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

    let input = RawLimineInput {
        base_revision_supported: BASE_REVISION.is_supported(),
        base_revision_valid: BASE_REVISION.is_valid(),
        protocol_revision: BASE_REVISION.loaded_revision().unwrap_or(0),
        bootloader_name: Some(bl_info.name().as_bytes()),
        bootloader_version: Some(bl_info.version().as_bytes()),
        hhdm_offset,
        kernel_phys_base: Some(exec_addr.physical_base()),
        kernel_virt_base: Some(exec_addr.virtual_base()),
        kernel_size: Some(exec_file.file().size()),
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
            .map(|r| r.cmdline().to_bytes()),
        contract_phys_range,
    };

    let contract = adapt_limine_input(&input, phys_width)?;
    slot.publish(contract)
}
