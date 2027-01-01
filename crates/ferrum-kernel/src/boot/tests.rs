// SPDX-License-Identifier: GPL-2.0-or-later

use ::limine::memory_map::EntryType;

use super::contract::{
    BootContract, BootContractSlot, BootDiagnostic, BootError, BootFeatures, BootModule,
    BootModuleList, BootloaderInfo, BoundedBytes, BoundedDiagnostics, CONTRACT_VERSION_MAJOR,
    CapacityKind, ContractVersion, FirmwareLocator, FirmwareLocatorKind, FramebufferInfo,
    KernelImageInfo, MAX_BOOT_MODULES, MAX_CMDLINE_BYTES, MAX_MODULE_NAME_BYTES,
    MAX_NORMALIZED_REGIONS, MAX_RAW_MEMORY_MAP_ENTRIES, MAX_RESERVATION_RECORDS, PhysAddrWidth,
    PhysRange,
};
use super::limine::{
    KernelExtentInput, RawLimineFramebuffer, RawLimineInput, RawLimineMemEntry, RawLimineModule,
    adapt_limine_input, adapt_limine_input_into, derive_elf64_loaded_image_size,
    gate_and_read_limine,
};
use super::memory_map::{
    MemoryClass, NormalizedMemoryMap, RawMemoryRegion, ReservationKind, ReservationOverlay,
    normalize_memory_map,
};
use super::ownership::{
    ConsumerId, MAX_OWNERSHIP_RECORDS, OwnerClass, OwnershipInventory, OwnershipRecord,
    ResourceKind,
};

fn test_width() -> PhysAddrWidth {
    PhysAddrWidth::new(40).expect("40-bit width is valid")
}

fn minimal_contract() -> BootContract {
    let width = test_width();
    let k_range = PhysRange::from_base_len(0x20_0000, 0x10_0000, width).unwrap();
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x10_0000, 0x400_0000, width).unwrap(),
        class: MemoryClass::Usable,
    }];
    let overlays = [ReservationOverlay {
        range: k_range,
        kind: ReservationKind::KernelImage,
    }];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    let mut ownership = OwnershipInventory::new();
    ownership
        .push(
            OwnershipRecord::new(
                ResourceKind::KernelImage,
                Some(k_range),
                OwnerClass::KernelPermanent,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();

    BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: width,
        features: BootFeatures::empty(),
        bootloader: BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"synthetic", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 1,
        },
        hhdm_offset: None,
        kernel_image: KernelImageInfo {
            phys_range: k_range,
            virtual_base: 0xffff_8000_0020_0000,
        },
        memory_map: map,
        modules: BootModuleList::new(),
        framebuffer: None,
        firmware: None,
        cmdline: None,
        ownership,
        diagnostics: diag,
    }
}

#[test]
fn boot_contract_minimal_valid_publishes() {
    let slot = BootContractSlot::new();
    assert!(slot.get().is_none());
    let published = slot.publish(minimal_contract()).expect("minimal valid");
    assert_eq!(published.version, ContractVersion::CURRENT);
    assert!(published.framebuffer.is_none());
    assert!(published.firmware.is_none());
    assert!(published.cmdline.is_none());
    assert!(slot.get().is_some());
}

#[test]
fn boot_contract_maximal_valid_publishes() {
    let width = test_width();
    let mut c = minimal_contract();
    for i in 0..MAX_BOOT_MODULES {
        let name = [b'm'; MAX_MODULE_NAME_BYTES];
        let base = 0x1000_0000 + (i as u64) * 0x10000;
        c.modules
            .push(BootModule {
                name: BoundedBytes::try_from_slice(&name, CapacityKind::ModuleName).unwrap(),
                phys_range: PhysRange::from_base_len(base, 0x1000, width).unwrap(),
            })
            .unwrap();
    }
    c.framebuffer = Some(FramebufferInfo {
        phys_range: PhysRange::from_base_len(0xe000_0000, 1920 * 1080 * 4, width).unwrap(),
        width: 1920,
        height: 1080,
        pitch: 1920 * 4,
        bpp: 32,
        memory_model: 1,
        red_mask_size: 8,
        red_mask_shift: 16,
        green_mask_size: 8,
        green_mask_shift: 8,
        blue_mask_size: 8,
        blue_mask_shift: 0,
    });
    c.firmware = Some(FirmwareLocator {
        kind: FirmwareLocatorKind::AcpiRsdp,
        phys_addr: 0x000f_0000,
    });
    c.cmdline = Some(
        BoundedBytes::try_from_slice(&[b'x'; MAX_CMDLINE_BYTES], CapacityKind::BootloaderName)
            .unwrap(),
    );
    let slot = BootContractSlot::new();
    let published = slot.publish(c).expect("maximal valid");
    assert_eq!(published.modules.len(), MAX_BOOT_MODULES);
    assert_eq!(published.cmdline.unwrap().len(), MAX_CMDLINE_BYTES);
}

#[test]
fn boot_contract_version_compatibility_and_rejection() {
    let mut ok_minor = minimal_contract();
    ok_minor.version = ContractVersion {
        major: CONTRACT_VERSION_MAJOR,
        minor: 99,
    };
    let slot = BootContractSlot::new();
    assert!(slot.publish(ok_minor).is_ok());

    let mut bad_major = minimal_contract();
    bad_major.version = ContractVersion {
        major: CONTRACT_VERSION_MAJOR + 1,
        minor: 0,
    };
    let slot2 = BootContractSlot::new();
    assert_eq!(
        slot2.publish(bad_major).unwrap_err(),
        BootError::UnsupportedContractMajorVersion
    );
    assert!(slot2.get().is_none());
}

#[test]
fn boot_contract_missing_mandatory_and_no_partial_publication() {
    let slot = BootContractSlot::new();
    let mut bad = minimal_contract();
    bad.memory_map = NormalizedMemoryMap::new();
    assert_eq!(
        slot.publish(bad).unwrap_err(),
        BootError::MissingMandatoryData("normalized memory map")
    );
    assert!(slot.get().is_none());

    let mut bad_bl = minimal_contract();
    bad_bl.bootloader.name = BoundedBytes::empty();
    assert_eq!(
        slot.publish(bad_bl).unwrap_err(),
        BootError::MissingMandatoryData("bootloader name")
    );
    assert!(slot.get().is_none());

    // Double publication is rejected.
    assert!(slot.publish(minimal_contract()).is_ok());
    assert_eq!(
        slot.publish(minimal_contract()).unwrap_err(),
        BootError::AlreadyPublished
    );
}

#[test]
fn memmap_unsorted_duplicate_and_gaps() {
    let width = test_width();
    let raw = [
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x30_0000, 0x10_0000, width).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x10_0000, 0x10_0000, width).unwrap(),
            class: MemoryClass::Usable,
        },
        // Duplicate of [0x10_0000, 0x20_0000)
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x10_0000, 0x10_0000, width).unwrap(),
            class: MemoryClass::Usable,
        },
    ];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &[], width, &mut diag).unwrap();
    // Gap [0x20_0000, 0x30_0000) must NOT be inferred as RAM.
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.get(0).unwrap().range,
        PhysRange::new(0x10_0000, 0x20_0000, width).unwrap()
    );
    assert_eq!(
        map.get(1).unwrap().range,
        PhysRange::new(0x30_0000, 0x40_0000, width).unwrap()
    );
}

#[test]
fn memmap_nested_partial_overlaps_and_restrictive_precedence() {
    let width = test_width();
    let raw = [
        RawMemoryRegion {
            range: PhysRange::new(0x10_0000, 0x50_0000, width).unwrap(),
            class: MemoryClass::Usable,
        },
        // Partial overlap with Reserved
        RawMemoryRegion {
            range: PhysRange::new(0x20_0000, 0x30_0000, width).unwrap(),
            class: MemoryClass::Reserved,
        },
        // Nested Device inside Reserved, plus extension into Usable
        RawMemoryRegion {
            range: PhysRange::new(0x28_0000, 0x38_0000, width).unwrap(),
            class: MemoryClass::Device,
        },
        // Unusable inside Usable
        RawMemoryRegion {
            range: PhysRange::new(0x40_0000, 0x48_0000, width).unwrap(),
            class: MemoryClass::Unusable,
        },
        // Unknown at end
        RawMemoryRegion {
            range: PhysRange::new(0x48_0000, 0x50_0000, width).unwrap(),
            class: MemoryClass::Unknown,
        },
    ];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &[], width, &mut diag).unwrap();
    assert!(!diag.is_empty());
    assert_eq!(map.get(0).unwrap().class, MemoryClass::Usable);
    assert_eq!(
        map.get(0).unwrap().range,
        PhysRange::new(0x10_0000, 0x20_0000, width).unwrap()
    );
    // [0x20_0000, 0x30_0000) is Reserved (Reserved > Device > Usable)
    assert_eq!(map.get(1).unwrap().class, MemoryClass::Reserved);
    assert_eq!(
        map.get(1).unwrap().range,
        PhysRange::new(0x20_0000, 0x30_0000, width).unwrap()
    );
    // [0x30_0000, 0x38_0000) is Device
    assert_eq!(map.get(2).unwrap().class, MemoryClass::Device);
    // [0x38_0000, 0x40_0000) is Usable
    assert_eq!(map.get(3).unwrap().class, MemoryClass::Usable);
    // [0x40_0000, 0x48_0000) is Unusable
    assert_eq!(map.get(4).unwrap().class, MemoryClass::Unusable);
    // [0x48_0000, 0x50_0000) is Unknown
    assert_eq!(map.get(5).unwrap().class, MemoryClass::Unknown);
}

#[test]
fn memmap_reclaimable_conflict_and_adjacent_overlay_boundary() {
    let width = test_width();
    let raw = [
        RawMemoryRegion {
            range: PhysRange::new(0x10_0000, 0x30_0000, width).unwrap(),
            class: MemoryClass::BootloaderReclaimable,
        },
        RawMemoryRegion {
            range: PhysRange::new(0x20_0000, 0x30_0000, width).unwrap(),
            class: MemoryClass::FirmwareReclaimable,
        },
    ];
    let overlays = [ReservationOverlay {
        range: PhysRange::new(0x10_0000, 0x18_0000, width).unwrap(),
        kind: ReservationKind::KernelImage,
    }];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    assert_eq!(map.len(), 3);
    assert_eq!(map.get(0).unwrap().class, MemoryClass::Reserved);
    assert_eq!(
        map.get(1).unwrap().class,
        MemoryClass::BootloaderReclaimable
    );
    assert_eq!(map.get(2).unwrap().class, MemoryClass::Reserved);
}

#[test]
fn phys_range_validation_and_width_bounds() {
    assert_eq!(
        PhysAddrWidth::new(31).unwrap_err(),
        BootError::UnsupportedPhysAddrWidth
    );
    assert_eq!(
        PhysAddrWidth::new(53).unwrap_err(),
        BootError::UnsupportedPhysAddrWidth
    );
    let width = PhysAddrWidth::new(36).unwrap();
    assert_eq!(
        PhysRange::from_base_len(0x1000, 0, width).unwrap_err(),
        BootError::ZeroLengthRange
    );
    assert_eq!(
        PhysRange::from_base_len(u64::MAX - 10, 20, width).unwrap_err(),
        BootError::ArithmeticOverflow
    );
    assert_eq!(
        PhysRange::from_base_len_aligned(0x1001, 0x1000, 4096, width).unwrap_err(),
        BootError::MisalignedAddress
    );
    let limit = width.exclusive_limit();
    assert!(PhysRange::new(limit - 0x1000, limit, width).is_ok());
    assert_eq!(
        PhysRange::new(limit - 0x1000, limit + 1, width).unwrap_err(),
        BootError::PhysAddressOutOfRange
    );
}

#[test]
fn memmap_capacity_overflows() {
    let width = test_width();
    let unit = RawMemoryRegion {
        range: PhysRange::from_base_len(0x1000, 0x1000, width).unwrap(),
        class: MemoryClass::Usable,
    };
    let too_many_raw = [unit; MAX_RAW_MEMORY_MAP_ENTRIES + 1];
    let mut diag = BoundedDiagnostics::new();
    assert_eq!(
        normalize_memory_map(&too_many_raw, &[], width, &mut diag).unwrap_err(),
        BootError::CapacityOverflow(CapacityKind::RawMemoryMap)
    );

    let ov_unit = ReservationOverlay {
        range: PhysRange::from_base_len(0x1000, 0x1000, width).unwrap(),
        kind: ReservationKind::KernelImage,
    };
    let too_many_ov = [ov_unit; MAX_RESERVATION_RECORDS + 1];
    assert_eq!(
        normalize_memory_map(&[unit], &too_many_ov, width, &mut diag).unwrap_err(),
        BootError::CapacityOverflow(CapacityKind::ReservationRecords)
    );

    // Trigger normalized output overflow (>1024 segments) using 256 raw + 128 overlays
    // where 256 raw disjoint regions * interleaved overlays would exceed 1024?
    // Actually 256 raw + 128 overlays has at most 768 boundaries -> at most 767 segments!
    // Verify NormalizedMemoryMap::push itself rejects at MAX_NORMALIZED_REGIONS.
    let mut nmap = NormalizedMemoryMap::new();
    for i in 0..MAX_NORMALIZED_REGIONS {
        nmap.push(super::memory_map::NormalizedMemoryRegion {
            range: PhysRange::from_base_len(0x1000 + (i as u64) * 0x1000, 0x1000, width).unwrap(),
            class: MemoryClass::Usable,
            overlay_mask: 0,
        })
        .unwrap();
    }
    assert_eq!(
        nmap.push(super::memory_map::NormalizedMemoryRegion {
            range: PhysRange::from_base_len(0x1000_0000, 0x1000, width).unwrap(),
            class: MemoryClass::Usable,
            overlay_mask: 0,
        })
        .unwrap_err(),
        BootError::CapacityOverflow(CapacityKind::NormalizedRegions)
    );
}

#[test]
fn ownership_region_specific_release_and_no_premature_release() {
    let width = test_width();
    let r1 = PhysRange::from_base_len(0x10_0000, 0x1_0000, width).unwrap();
    let r2 = PhysRange::from_base_len(0x20_0000, 0x1_0000, width).unwrap();
    let r3 = PhysRange::from_base_len(0x30_0000, 0x1_0000, width).unwrap();

    let mut inv = OwnershipInventory::new();
    let idx1 = inv
        .push(
            OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(r1),
                OwnerClass::BootloaderReclaimable,
                (ConsumerId::KernelInit as u32) | (ConsumerId::PmmInit as u32),
                false,
            )
            .unwrap(),
        )
        .unwrap();
    let idx2 = inv
        .push(
            OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(r2),
                OwnerClass::BootloaderReclaimable,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();
    let idx_uncertain = inv
        .push(
            OwnershipRecord::new(
                ResourceKind::UnknownResource,
                Some(r3),
                OwnerClass::Uncertain,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();

    assert!(!inv.get(idx1).unwrap().release_eligible);
    assert!(!inv.get(idx2).unwrap().release_eligible);

    // Partial consumer completion on idx1 must NOT mark it release-eligible.
    assert!(
        !inv.mark_consumer_done(idx1, ConsumerId::KernelInit)
            .unwrap()
    );
    assert!(!inv.get(idx1).unwrap().release_eligible);

    // Finishing idx2 releases ONLY idx2, not idx1.
    assert!(
        inv.mark_consumer_done(idx2, ConsumerId::KernelInit)
            .unwrap()
    );
    assert!(inv.get(idx2).unwrap().release_eligible);
    assert!(!inv.get(idx1).unwrap().release_eligible);

    // Finishing remaining consumer on idx1 makes idx1 release-eligible.
    assert!(inv.mark_consumer_done(idx1, ConsumerId::PmmInit).unwrap());
    assert!(inv.get(idx1).unwrap().release_eligible);

    // Uncertain ownership is NEVER release-eligible even after consumer finishes.
    assert!(
        !inv.mark_consumer_done(idx_uncertain, ConsumerId::KernelInit)
            .unwrap()
    );
    assert!(!inv.get(idx_uncertain).unwrap().release_eligible);

    // Inconsistent record (BootloaderReclaimable without range) is rejected.
    assert_eq!(
        OwnershipRecord::new(
            ResourceKind::BootloaderData,
            None,
            OwnerClass::BootloaderReclaimable,
            0,
            false,
        )
        .unwrap_err(),
        BootError::OwnershipInconsistent
    );
}

#[test]
fn limine_adapter_missing_malformed_and_bounded_handling() {
    let width = test_width();
    let entries = [
        RawLimineMemEntry {
            base: 0x10_0000,
            length: 0x400_0000,
            entry_type: EntryType::USABLE,
        },
        RawLimineMemEntry {
            base: 0x500_0000,
            length: 0x1_0000,
            entry_type: EntryType::BOOTLOADER_RECLAIMABLE,
        },
        RawLimineMemEntry {
            base: 0x600_0000,
            length: 0x1_0000,
            entry_type: EntryType::ACPI_RECLAIMABLE,
        },
        RawLimineMemEntry {
            base: 0x700_0000,
            length: 0x1_0000,
            entry_type: EntryType::BAD_MEMORY,
        },
    ];
    let base_input = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: Some(0xffff_8000_0000_0000),
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: Some(RawLimineFramebuffer {
            virt_addr: 0xffff_8000_e000_0000,
            width: 800,
            height: 600,
            pitch: 3200,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        }),
        rsdp_addr: Some(0x000f_0000),
        cmdline: Some(b"console=early"),
        contract_phys_range: Some(PhysRange::from_base_len(0x40_0000, 0x1_0000, width).unwrap()),
    };

    let contract = adapt_limine_input(&base_input, width).expect("valid limine input");
    assert_eq!(contract.bootloader.name.as_bytes(), b"Limine");
    assert_eq!(
        contract.framebuffer.unwrap().phys_range.start(),
        0xe000_0000
    );
    assert_eq!(contract.firmware.unwrap().phys_addr, 0x000f_0000);
    assert_eq!(contract.cmdline.unwrap().as_bytes(), b"console=early");

    // Unsupported base revision fails.
    let mut bad_rev = RawLimineInput {
        base_revision_supported: false,
        ..base_input
    };
    assert_eq!(
        adapt_limine_input(&bad_rev, width).unwrap_err(),
        BootError::UnsupportedProtocolRevision
    );
    bad_rev.base_revision_supported = true;

    // Missing mandatory memory map fails.
    let missing_mm = RawLimineInput {
        memmap: None,
        ..bad_rev
    };
    assert_eq!(
        adapt_limine_input(&missing_mm, width).unwrap_err(),
        BootError::MissingMandatoryData("memory map")
    );

    // Oversized cmdline omits cmdline with bounded diagnostic.
    let big_cmd = [b'a'; MAX_CMDLINE_BYTES + 1];
    let oversized_cmd = RawLimineInput {
        cmdline: Some(&big_cmd),
        ..base_input
    };
    let c_cmd = adapt_limine_input(&oversized_cmd, width).expect("oversized cmdline omitted");
    assert!(c_cmd.cmdline.is_none());
    assert!(
        c_cmd
            .diagnostics
            .as_slice()
            .contains(&Some(BootDiagnostic::CmdlineOmittedOversized))
    );

    // Oversized module name rejects the whole contract.
    let big_mod_name = [b'm'; MAX_MODULE_NAME_BYTES + 1];
    let mods = [RawLimineModule {
        name: &big_mod_name,
        virt_addr: 0xffff_8000_0800_0000,
        size: 0x1000,
    }];
    let oversized_mod = RawLimineInput {
        modules: Some(&mods),
        ..base_input
    };
    assert_eq!(
        adapt_limine_input(&oversized_mod, width).unwrap_err(),
        BootError::CapacityOverflow(CapacityKind::ModuleName)
    );
}

#[test]
fn f01_base_revision_gate_rejects_before_response_access() {
    let err = gate_and_read_limine(false, true, || {
        panic!("response accessor must not be called when base revision is unsupported");
    })
    .err()
    .unwrap();
    assert_eq!(err, BootError::UnsupportedProtocolRevision);

    let err2 = gate_and_read_limine(true, false, || {
        panic!("response accessor must not be called when base revision is invalid");
    })
    .err()
    .unwrap();
    assert_eq!(err2, BootError::UnsupportedProtocolRevision);
}

fn synthetic_elf64_with_bss(file_size: usize, p_vaddr: u64, p_memsz: u64) -> [u8; 256] {
    assert!((120..=256).contains(&file_size));
    let mut elf = [0u8; 256];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EI_VERSION = EV_CURRENT
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // e_type = ET_EXEC
    elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // e_machine = EM_X86_64
    elf[20..24].copy_from_slice(&1u32.to_le_bytes()); // e_version = EV_CURRENT
    elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    elf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

    // Program header 0 at offset 64: PT_LOAD with p_memsz > file_size (includes .bss)
    elf[64..68].copy_from_slice(&1u32.to_le_bytes()); // p_type = PT_LOAD
    elf[80..88].copy_from_slice(&p_vaddr.to_le_bytes()); // p_vaddr
    elf[96..104].copy_from_slice(&(file_size as u64).to_le_bytes()); // p_filesz
    elf[104..112].copy_from_slice(&p_memsz.to_le_bytes()); // p_memsz
    elf
}

#[test]
fn f02_elf64_loaded_image_size_diverges_from_file_size() {
    let file_size = 128usize;
    let mem_size = 0x25_0000u64;
    let elf = synthetic_elf64_with_bss(file_size, 0xffff_ffff_8000_0000, mem_size);
    let derived = derive_elf64_loaded_image_size(&elf[..file_size]).unwrap();
    assert_eq!(derived, mem_size);
    assert_ne!(derived, file_size as u64);

    // Malformed ELF fails closed instead of falling back to file size.
    let bad = [0u8; 128];
    assert_eq!(
        derive_elf64_loaded_image_size(&bad).unwrap_err(),
        BootError::MalformedResponse("kernel elf ident")
    );
}

#[test]
fn f03_ownership_reconciles_with_final_normalized_map() {
    let width = test_width();
    let entries = [
        // Broad BootloaderReclaimable [0x100_0000, 0x160_0000)
        RawLimineMemEntry {
            base: 0x100_0000,
            length: 0x60_0000,
            entry_type: EntryType::BOOTLOADER_RECLAIMABLE,
        },
        // Partial overlap with Reserved [0x110_0000, 0x120_0000)
        RawLimineMemEntry {
            base: 0x110_0000,
            length: 0x10_0000,
            entry_type: EntryType::RESERVED,
        },
        // Overlap with Device [0x120_0000, 0x130_0000)
        RawLimineMemEntry {
            base: 0x120_0000,
            length: 0x10_0000,
            entry_type: EntryType::FRAMEBUFFER,
        },
        // Overlap with Unknown [0x130_0000, 0x140_0000)
        RawLimineMemEntry {
            base: 0x130_0000,
            length: 0x10_0000,
            // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
            entry_type: unsafe { core::mem::transmute::<u64, EntryType>(99) },
        },
        // Conflicting reclaimable: FirmwareReclaimable [0x140_0000, 0x150_0000) -> Reserved
        RawLimineMemEntry {
            base: 0x140_0000,
            length: 0x10_0000,
            entry_type: EntryType::ACPI_RECLAIMABLE,
        },
        // Full overlap with Reserved on a second BootloaderReclaimable entry
        RawLimineMemEntry {
            base: 0x200_0000,
            length: 0x10_0000,
            entry_type: EntryType::BOOTLOADER_RECLAIMABLE,
        },
        RawLimineMemEntry {
            base: 0x200_0000,
            length: 0x10_0000,
            entry_type: EntryType::RESERVED,
        },
    ];

    // Kernel image overlay sits inside [0x100_0000, 0x108_0000)
    // Unaffected remaining subranges: [0x108_0000, 0x110_0000) and [0x150_0000, 0x160_0000)
    let input = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: Some(0xffff_8000_0000_0000),
        kernel_phys_base: Some(0x100_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x8_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: None,
        cmdline: None,
        contract_phys_range: None,
    };

    let mut contract = adapt_limine_input(&input, width).expect("reconciled contract");

    let mut reclaimable_ranges = [None; 8];
    let mut r_count = 0usize;
    for i in 0..contract.ownership.len() {
        let rec = contract.ownership.get(i).unwrap();
        if rec.owner == OwnerClass::BootloaderReclaimable {
            reclaimable_ranges[r_count] = rec.range;
            r_count += 1;
        }
    }
    assert_eq!(r_count, 2);
    assert_eq!(
        reclaimable_ranges[0],
        Some(PhysRange::new(0x108_0000, 0x110_0000, width).unwrap())
    );
    assert_eq!(
        reclaimable_ranges[1],
        Some(PhysRange::new(0x150_0000, 0x160_0000, width).unwrap())
    );

    // Every non-BootloaderReclaimable record can never become release-eligible.
    for i in 0..contract.ownership.len() {
        let owner = contract.ownership.get(i).unwrap().owner;
        if owner != OwnerClass::BootloaderReclaimable {
            assert!(
                !contract
                    .ownership
                    .mark_consumer_done(i, ConsumerId::KernelInit)
                    .unwrap()
            );
            assert!(
                !contract
                    .ownership
                    .mark_consumer_done(i, ConsumerId::PmmInit)
                    .unwrap()
            );
            assert!(!contract.ownership.get(i).unwrap().release_eligible);
        }
    }
}

#[test]
fn f04_hhdm_fail_closed_and_rsdp_revision_dependent() {
    let width = test_width();
    let entries = [RawLimineMemEntry {
        base: 0x10_0000,
        length: 0x400_0000,
        entry_type: EntryType::USABLE,
    }];
    let mods = [RawLimineModule {
        name: b"initrd",
        virt_addr: 0xffff_8000_0080_0000,
        size: 0x1000,
    }];

    let base = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: None,
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: Some(0x000f_0000),
        cmdline: None,
        contract_phys_range: None,
    };

    // Rev 3 RSDP is physical, so it succeeds even without HHDM.
    let rev3_ok = adapt_limine_input(&base, width).unwrap();
    assert_eq!(rev3_ok.firmware.unwrap().phys_addr, 0x000f_0000);

    // Rev 4 RSDP is HHDM virtual, so missing HHDM fails closed.
    let rev4_no_hhdm = RawLimineInput {
        protocol_revision: 4,
        rsdp_addr: Some(0xffff_8000_000f_0000),
        ..base
    };
    assert_eq!(
        adapt_limine_input(&rev4_no_hhdm, width).unwrap_err(),
        BootError::MissingMandatoryData("hhdm offset")
    );

    // Rev 4 RSDP with valid HHDM converts cleanly.
    let rev4_ok = RawLimineInput {
        hhdm_offset: Some(0xffff_8000_0000_0000),
        ..rev4_no_hhdm
    };
    assert_eq!(
        adapt_limine_input(&rev4_ok, width)
            .unwrap()
            .firmware
            .unwrap()
            .phys_addr,
        0x000f_0000
    );

    // Modules without HHDM fail closed.
    let mod_no_hhdm = RawLimineInput {
        modules: Some(&mods),
        ..base
    };
    assert_eq!(
        adapt_limine_input(&mod_no_hhdm, width).unwrap_err(),
        BootError::MissingMandatoryData("hhdm offset")
    );

    // Invalid HHDM pointer (< offset) fails closed.
    let mod_bad_ptr = [RawLimineModule {
        name: b"initrd",
        virt_addr: 0x1000,
        size: 0x1000,
    }];
    let bad_hhdm = RawLimineInput {
        hhdm_offset: Some(0xffff_8000_0000_0000),
        modules: Some(&mod_bad_ptr),
        ..base
    };
    assert_eq!(
        adapt_limine_input(&bad_hhdm, width).unwrap_err(),
        BootError::InvalidRange
    );
}

#[test]
fn f05_firmware_reclaimable_tracked_and_never_released() {
    let width = test_width();
    let entries = [
        RawLimineMemEntry {
            base: 0x10_0000,
            length: 0x20_0000,
            entry_type: EntryType::USABLE,
        },
        RawLimineMemEntry {
            base: 0x500_0000,
            length: 0x2_0000,
            entry_type: EntryType::ACPI_RECLAIMABLE,
        },
    ];
    let input = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: None,
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: None,
        cmdline: None,
        contract_phys_range: None,
    };
    let mut contract = adapt_limine_input(&input, width).unwrap();
    let fw_idx = (0..contract.ownership.len())
        .find(|&i| {
            let r = contract.ownership.get(i).unwrap();
            r.owner == OwnerClass::FirmwareRetained
                && r.range == Some(PhysRange::new(0x500_0000, 0x502_0000, width).unwrap())
        })
        .expect("firmware reclaimable ownership record must exist");

    assert!(
        !contract
            .ownership
            .mark_consumer_done(fw_idx, ConsumerId::PlatformAcpi)
            .unwrap()
    );
    assert!(!contract.ownership.get(fw_idx).unwrap().release_eligible);
}

#[test]
fn f07_ownership_inventory_capacity_overflow_fails_closed() {
    let width = test_width();
    let mut inv = OwnershipInventory::new();
    let range = PhysRange::from_base_len(0x1000, 0x1000, width).unwrap();
    for _ in 0..MAX_OWNERSHIP_RECORDS {
        inv.push(
            OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(range),
                OwnerClass::BootloaderReclaimable,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();
    }
    assert_eq!(
        inv.push(
            OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(range),
                OwnerClass::BootloaderReclaimable,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap_err(),
        BootError::CapacityOverflow(CapacityKind::OwnershipRecords)
    );
}

#[test]
fn r02_reserved_mapped_entry_maps_to_reserved_and_never_released() {
    let width = test_width();
    let entries = [
        RawLimineMemEntry {
            base: 0x10_0000,
            length: 0x40_0000,
            entry_type: EntryType::USABLE,
        },
        // Raw Limine Base Revision 4+ RESERVED_MAPPED (type 8) overlapping Usable
        RawLimineMemEntry {
            base: 0x30_0000,
            length: 0x10_0000,
            // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
            entry_type: unsafe { core::mem::transmute::<u64, EntryType>(8) },
        },
        // Genuinely unrecognized type remains Unknown
        RawLimineMemEntry {
            base: 0x60_0000,
            length: 0x10_0000,
            // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
            entry_type: unsafe { core::mem::transmute::<u64, EntryType>(99) },
        },
    ];
    let input = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 4,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: Some(0xffff_8000_0000_0000),
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: None,
        cmdline: None,
        contract_phys_range: None,
    };
    let mut contract = adapt_limine_input(&input, width).unwrap();

    let reserved_mapped_seg = (0..contract.memory_map.len())
        .map(|i| contract.memory_map.get(i).unwrap())
        .find(|r| r.range == PhysRange::new(0x30_0000, 0x40_0000, width).unwrap())
        .expect("RESERVED_MAPPED segment present");
    assert_eq!(reserved_mapped_seg.class, MemoryClass::Reserved);

    // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
    let unknown_type = unsafe { core::mem::transmute::<u64, EntryType>(99) };
    assert_eq!(
        super::limine::map_entry_type(unknown_type, 4),
        MemoryClass::Unknown
    );

    let unknown_seg = (0..contract.memory_map.len())
        .map(|i| contract.memory_map.get(i).unwrap())
        .find(|r| r.range == PhysRange::new(0x60_0000, 0x70_0000, width).unwrap())
        .expect("unrecognized segment present");
    assert_eq!(unknown_seg.class, MemoryClass::Reserved);
    assert_ne!(
        unknown_seg.overlay_mask & (ReservationKind::UncertainOwnership as u8),
        0
    );

    for i in 0..contract.ownership.len() {
        let owner = contract.ownership.get(i).unwrap().owner;
        if owner != OwnerClass::BootloaderReclaimable {
            assert!(
                !contract
                    .ownership
                    .mark_consumer_done(i, ConsumerId::KernelInit)
                    .unwrap()
            );
            assert!(!contract.ownership.get(i).unwrap().release_eligible);
        }
    }
}

#[test]
fn r03_elf64_validation_rejects_invalid_headers_and_segments() {
    let base = synthetic_elf64_with_bss(128, 0xffff_ffff_8000_0000, 0x1000);

    // Wrong ELF machine (e.g. aarch64 = 183)
    let mut bad_machine = base;
    bad_machine[18..20].copy_from_slice(&183u16.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_machine[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf machine")
    );

    // Invalid EI_VERSION
    let mut bad_ei_ver = base;
    bad_ei_ver[6] = 2;
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_ei_ver[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf ident")
    );

    // Invalid e_version
    let mut bad_e_ver = base;
    bad_e_ver[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_e_ver[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf version")
    );

    // Invalid e_ehsize
    let mut bad_ehsize = base;
    bad_ehsize[52..54].copy_from_slice(&32u16.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_ehsize[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf ehsize")
    );

    // Unsupported ELF type (ET_REL = 1)
    let mut bad_type = base;
    bad_type[16..18].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_type[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf type")
    );

    // p_filesz > p_memsz
    let mut bad_filesz = base;
    bad_filesz[104..112].copy_from_slice(&64u64.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_filesz[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf p_filesz")
    );

    // p_offset + p_filesz out of file bounds
    let mut bad_file_bounds = base;
    bad_file_bounds[72..80].copy_from_slice(&64u64.to_le_bytes()); // p_offset = 64, p_filesz = 128
    assert_eq!(
        derive_elf64_loaded_image_size(&bad_file_bounds[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf file bounds")
    );

    // p_offset + p_filesz overflow
    let mut ovf_file = base;
    ovf_file[72..80].copy_from_slice(&(u64::MAX - 10).to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&ovf_file[..128]).unwrap_err(),
        BootError::ArithmeticOverflow
    );

    // Arithmetic overflow in p_vaddr + p_memsz
    let mut ovf_vaddr = base;
    ovf_vaddr[80..88].copy_from_slice(&(u64::MAX - 100).to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&ovf_vaddr[..128]).unwrap_err(),
        BootError::ArithmeticOverflow
    );

    // Empty / missing PT_LOAD (e.g. PT_NOTE = 4)
    let mut no_load = base;
    no_load[64..68].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        derive_elf64_loaded_image_size(&no_load[..128]).unwrap_err(),
        BootError::MalformedResponse("kernel elf pt_load")
    );
}

#[test]
fn r03_elf64_valid_et_exec_et_dyn_multi_segment_gaps_and_bss() {
    // 2 PT_LOAD segments with a virtual gap and BSS, plus relocated p_paddr != p_vaddr
    let mut elf = [0u8; 256];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2;
    elf[5] = 1;
    elf[6] = 1;
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[52..54].copy_from_slice(&64u16.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&2u16.to_le_bytes()); // 2 program headers

    // Phdr 0 (offset 64): vaddr 0xffff_ffff_8000_0000, paddr 0x10_0000 (differs!), filesz 128, memsz 0x2000
    elf[64..68].copy_from_slice(&1u32.to_le_bytes());
    elf[80..88].copy_from_slice(&0xffff_ffff_8000_0000u64.to_le_bytes());
    elf[88..96].copy_from_slice(&0x10_0000u64.to_le_bytes());
    elf[96..104].copy_from_slice(&128u64.to_le_bytes());
    elf[104..112].copy_from_slice(&0x2000u64.to_le_bytes());

    // Phdr 1 (offset 120): vaddr 0xffff_ffff_8001_0000 (gap of 0xe000), filesz 64, memsz 0x4000 (BSS)
    elf[120..124].copy_from_slice(&1u32.to_le_bytes());
    elf[136..144].copy_from_slice(&0xffff_ffff_8001_0000u64.to_le_bytes());
    elf[144..152].copy_from_slice(&0x11_0000u64.to_le_bytes());
    elf[152..160].copy_from_slice(&64u64.to_le_bytes());
    elf[160..168].copy_from_slice(&0x4000u64.to_le_bytes());

    let expected_span = 0x1_4000u64;
    assert_eq!(derive_elf64_loaded_image_size(&elf).unwrap(), expected_span);

    // ET_DYN (PIE kernel) is equally supported.
    elf[16..18].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(derive_elf64_loaded_image_size(&elf).unwrap(), expected_span);
}

#[test]
fn r02_revision_aware_reserved_mapped_classification() {
    let width = test_width();
    // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
    let type_8 = unsafe { core::mem::transmute::<u64, EntryType>(8) };
    // SAFETY: `EntryType` is `#[repr(transparent)]` over `u64` in pinned `limine = "=0.5.0"`.
    let type_99 = unsafe { core::mem::transmute::<u64, EntryType>(99) };

    // Revision 3: raw type 8 is unrecognized -> Unknown; revision 4: -> Reserved.
    assert_eq!(
        super::limine::map_entry_type(type_8, 3),
        MemoryClass::Unknown
    );
    assert_eq!(
        super::limine::map_entry_type(type_8, 4),
        MemoryClass::Reserved
    );
    assert_eq!(
        super::limine::map_entry_type(type_99, 3),
        MemoryClass::Unknown
    );
    assert_eq!(
        super::limine::map_entry_type(type_99, 4),
        MemoryClass::Unknown
    );

    let entries = [
        RawLimineMemEntry {
            base: 0x10_0000,
            length: 0x40_0000,
            entry_type: EntryType::USABLE,
        },
        RawLimineMemEntry {
            base: 0x30_0000,
            length: 0x10_0000,
            entry_type: type_8,
        },
    ];

    for rev in [3u64, 4u64] {
        let input = RawLimineInput {
            base_revision_supported: true,
            base_revision_valid: true,
            protocol_revision: rev,
            bootloader_name: Some(b"Limine"),
            bootloader_version: Some(b"8.0"),
            hhdm_offset: Some(0xffff_8000_0000_0000),
            kernel_phys_base: Some(0x20_0000),
            kernel_virt_base: Some(0xffff_ffff_8000_0000),
            kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
            memmap: Some(&entries),
            modules: None,
            framebuffer: None,
            rsdp_addr: None,
            cmdline: None,
            contract_phys_range: None,
        };
        let mut contract = adapt_limine_input(&input, width).unwrap();
        let seg = (0..contract.memory_map.len())
            .map(|i| contract.memory_map.get(i).unwrap())
            .find(|r| r.range == PhysRange::new(0x30_0000, 0x40_0000, width).unwrap())
            .unwrap();
        assert_eq!(seg.class, MemoryClass::Reserved);
        if rev == 3 {
            assert_ne!(
                seg.overlay_mask & (ReservationKind::UncertainOwnership as u8),
                0
            );
        } else {
            assert_eq!(
                seg.overlay_mask & (ReservationKind::UncertainOwnership as u8),
                0
            );
        }

        for i in 0..contract.ownership.len() {
            let owner = contract.ownership.get(i).unwrap().owner;
            if owner != OwnerClass::BootloaderReclaimable {
                assert!(
                    !contract
                        .ownership
                        .mark_consumer_done(i, ConsumerId::KernelInit)
                        .unwrap()
                );
                assert!(!contract.ownership.get(i).unwrap().release_eligible);
            }
        }
    }
}

#[test]
fn step8_transactional_publish_with_rollback_and_reuse() {
    let width = test_width();
    let slot = BootContractSlot::new();
    let entries = [RawLimineMemEntry {
        base: 0x10_0000,
        length: 0x40_0000,
        entry_type: EntryType::USABLE,
    }];
    let valid_input = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.0"),
        hhdm_offset: Some(0xffff_8000_0000_0000),
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: None,
        cmdline: Some(b"ok"),
        contract_phys_range: None,
    };

    // Failed build (missing memory map) must roll back slot to UNINIT (get() == None).
    let bad_input = RawLimineInput {
        memmap: None,
        ..valid_input
    };
    assert_eq!(
        slot.publish_with(|out| adapt_limine_input_into(&bad_input, width, out))
            .unwrap_err(),
        BootError::MissingMandatoryData("memory map")
    );
    assert!(slot.get().is_none());

    // Subsequent valid publish_with succeeds on the rolled-back slot.
    let published = slot
        .publish_with(|out| adapt_limine_input_into(&valid_input, width, out))
        .expect("valid transactional publish");
    assert_eq!(published.bootloader.name.as_bytes(), b"Limine");
    assert_eq!(published.cmdline.unwrap().as_bytes(), b"ok");
    assert!(slot.get().is_some());

    // Second publish_with is rejected without overwriting published contract.
    assert_eq!(
        slot.publish_with(|out| adapt_limine_input_into(&valid_input, width, out))
            .unwrap_err(),
        BootError::AlreadyPublished
    );
}

#[test]
fn wp15_invalid_limine_framebuffer_omitted_locally_without_failing_contract() {
    let width = test_width();
    let entries = [RawLimineMemEntry {
        base: 0x10_0000,
        length: 0x40_0000,
        entry_type: EntryType::USABLE,
    }];
    let base = RawLimineInput {
        base_revision_supported: true,
        base_revision_valid: true,
        protocol_revision: 3,
        bootloader_name: Some(b"Limine"),
        bootloader_version: Some(b"8.7"),
        hhdm_offset: Some(0xffff_8000_0000_0000),
        kernel_phys_base: Some(0x20_0000),
        kernel_virt_base: Some(0xffff_ffff_8000_0000),
        kernel_extent: Some(KernelExtentInput::LinkerExtent(0x10_0000)),
        memmap: Some(&entries),
        modules: None,
        framebuffer: None,
        rsdp_addr: None,
        cmdline: None,
        contract_phys_range: None,
    };

    for bad_fb in [
        // Zero width
        RawLimineFramebuffer {
            virt_addr: 0xffff_8000_e000_0000,
            width: 0,
            height: 600,
            pitch: 3200,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        },
        // height * pitch overflow
        RawLimineFramebuffer {
            virt_addr: 0xffff_8000_e000_0000,
            width: 800,
            height: 100,
            pitch: u64::MAX / 2,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        },
        // Invalid HHDM pointer (< hhdm_offset)
        RawLimineFramebuffer {
            virt_addr: 0x1000,
            width: 800,
            height: 600,
            pitch: 3200,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        },
    ] {
        let input = RawLimineInput {
            framebuffer: Some(bad_fb),
            ..base
        };
        let c = adapt_limine_input(&input, width).expect("contract must still publish");
        assert!(c.framebuffer.is_none());
        assert!(!c.features.contains(BootFeatures::FRAMEBUFFER));
        assert!(
            c.diagnostics
                .as_slice()
                .contains(&Some(BootDiagnostic::FramebufferOmittedInvalid))
        );
    }
}
