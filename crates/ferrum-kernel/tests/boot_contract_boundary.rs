// SPDX-License-Identifier: GPL-2.0-or-later

//! Adapter substitution test: proves Kernel-facing `ferrum_kernel::boot` and
//! `ferrum_kernel::console` interfaces require no Limine types (`BOOT-001`,
//! `BOOT-002`, `BOOT-003`, `FNC-V-08`).

use ferrum_kernel::boot::{
    BootContract, BootContractSlot, BootFeatures, BootModuleList, BootloaderInfo, BoundedBytes,
    BoundedDiagnostics, CapacityKind, ConsumerId, ContractVersion, FramebufferInfo,
    KernelImageInfo, MemoryClass, OwnerClass, OwnershipInventory, OwnershipRecord, PhysAddrWidth,
    PhysRange, RawMemoryRegion, ReservationKind, ReservationOverlay, ResourceKind,
    normalize_memory_map,
};
use ferrum_kernel::console::{
    ConsoleError, FramebufferSurface, GopTextRenderer, TextColor,
    validate_and_reconcile_framebuffer,
};
use ferrum_kernel::pmm::PmmAllocator;

struct FixtureSurface {
    bytes: Vec<u8>,
}

impl FramebufferSurface for FixtureSurface {
    fn total_bytes(&self) -> usize {
        self.bytes.len()
    }
    fn is_accessible(&self) -> bool {
        true
    }
    fn write_pixel_bytes(
        &mut self,
        byte_offset: usize,
        pixel: u32,
        bpp_bytes: u8,
    ) -> Result<(), ConsoleError> {
        let end = byte_offset + bpp_bytes as usize;
        let b = pixel.to_le_bytes();
        self.bytes[byte_offset..end].copy_from_slice(&b[..bpp_bytes as usize]);
        Ok(())
    }
}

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

#[test]
fn fnc_v08_non_limine_adapter_framebuffer_flows_through_fnc_and_pmm() {
    let width = PhysAddrWidth::new(40).unwrap();
    let k_range = PhysRange::from_base_len(0x20_0000, 0x1_0000, width).unwrap();
    let fb_range = PhysRange::from_base_len(0x0300_0000, 64 * 32 * 4, width).unwrap();
    let raw = [
        RawMemoryRegion {
            range: PhysRange::from_base_len(0x100_0000, 0x400_0000, width).unwrap(),
            class: MemoryClass::Usable,
        },
        RawMemoryRegion {
            range: fb_range,
            class: MemoryClass::Device,
        },
    ];
    let overlays = [
        ReservationOverlay {
            range: k_range,
            kind: ReservationKind::KernelImage,
        },
        ReservationOverlay {
            range: fb_range,
            kind: ReservationKind::FramebufferMmio,
        },
    ];
    let mut diag = BoundedDiagnostics::new();
    let map = normalize_memory_map(&raw, &overlays, width, &mut diag).unwrap();
    let contract = BootContract {
        version: ContractVersion::CURRENT,
        phys_addr_width: width,
        features: BootFeatures::FRAMEBUFFER,
        bootloader: BootloaderInfo {
            name: BoundedBytes::try_from_slice(b"ferrum-boot-sim", CapacityKind::BootloaderName)
                .unwrap(),
            version: BoundedBytes::try_from_slice(b"0.1", CapacityKind::BootloaderVersion).unwrap(),
            protocol_revision: 1,
        },
        hhdm_offset: Some(0xFFFF_8000_0000_0000),
        kernel_image: KernelImageInfo {
            phys_range: k_range,
            virtual_base: 0xFFFF_FFFF_8000_0000,
        },
        memory_map: map,
        modules: BootModuleList::new(),
        framebuffer: Some(FramebufferInfo {
            phys_range: fb_range,
            width: 64,
            height: 32,
            pitch: 64 * 4,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        }),
        firmware: None,
        cmdline: None,
        ownership: OwnershipInventory::new(),
        diagnostics: diag,
    };

    let validated = validate_and_reconcile_framebuffer(&contract).unwrap();
    let mut pmm = PmmAllocator::uninit();
    pmm.init_from_boot_contract(&contract).unwrap();
    assert!(
        pmm.range_is_excluded_from_free(validated.mapped_phys_start, validated.mapped_phys_end)
    );

    let mut surf = FixtureSurface {
        bytes: vec![0u8; validated.total_bytes as usize],
    };
    let mut renderer = GopTextRenderer::new();
    renderer
        .configure(
            validated.width as usize,
            validated.height as usize,
            validated.pitch as usize,
            validated.pixel_format,
        )
        .unwrap();
    renderer
        .write_bytes_bounded(&mut surf, b"OK", TextColor::Info, 8)
        .unwrap();
    assert!(surf.bytes.iter().any(|&b| b != 0));
}
