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
    RawLimineFramebuffer, RawLimineInput, RawLimineMemEntry, RawLimineModule, adapt_limine_input,
};
use super::memory_map::{
    MemoryClass, NormalizedMemoryMap, RawMemoryRegion, ReservationKind, ReservationOverlay,
    normalize_memory_map,
};
use super::ownership::{ConsumerId, OwnerClass, OwnershipInventory, OwnershipRecord, ResourceKind};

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
        kernel_size: Some(0x10_0000),
        memmap: Some(&entries),
        modules: None,
        framebuffer: Some(RawLimineFramebuffer {
            virt_or_phys_addr: 0xffff_8000_e000_0000,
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
        rsdp_addr: Some(0xffff_8000_000f_0000),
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
        phys_base: 0x800_0000,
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
