// SPDX-License-Identifier: GPL-2.0-or-later

//! Adapter substitution test: proves Kernel-facing `ferrum_kernel::boot`
//! interfaces require no Limine types (`BOOT-001`, `BOOT-002`, `BOOT-003`).

use ferrum_kernel::boot::{
    BootContract, BootContractSlot, BootFeatures, BootModuleList, BootloaderInfo, BoundedBytes,
    BoundedDiagnostics, CapacityKind, ConsumerId, ContractVersion, KernelImageInfo, MemoryClass,
    OwnerClass, OwnershipInventory, OwnershipRecord, PhysAddrWidth, PhysRange, RawMemoryRegion,
    ReservationKind, ReservationOverlay, ResourceKind, normalize_memory_map,
};

#[test]
fn adapter_substitution_without_limine_types() {
    let width = PhysAddrWidth::new(48).unwrap();
    let k_range = PhysRange::from_base_len(0x20_0000, 0x10_0000, width).unwrap();
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x10_0000, 0x100_0000, width).unwrap(),
        class: MemoryClass::Usable,
    }];
    let overlays = [ReservationOverlay {
        range: k_range,
        kind: ReservationKind::KernelImage,
    }];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    let mut ownership = OwnershipInventory::new();
    let idx = ownership
        .push(
            OwnershipRecord::new(
                ResourceKind::BootloaderData,
                Some(PhysRange::from_base_len(0x80_0000, 0x1_0000, width).unwrap()),
                OwnerClass::BootloaderReclaimable,
                ConsumerId::KernelInit as u32,
                false,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(
        ownership
            .mark_consumer_done(idx, ConsumerId::KernelInit)
            .unwrap()
    );

    let contract = BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: width,
        features: BootFeatures::empty(),
        bootloader: BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"alt-boot", CapacityKind::BootloaderName).unwrap(),
            version: BoundedBytes::try_from_slice(b"0.1", CapacityKind::BootloaderVersion).unwrap(),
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
    };

    let slot = BootContractSlot::new();
    let published = slot.publish(contract).unwrap();
    assert_eq!(published.bootloader.name.as_bytes(), b"alt-boot");
}
