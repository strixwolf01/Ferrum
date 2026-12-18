// SPDX-License-Identifier: GPL-2.0-or-later

//! Boot contract, Limine adapter, memory-map normalization, and boot ownership.
//!
//! Only normalized Kernel-facing types and publication APIs are exposed outside
//! this module. Limine protocol types remain private to [`limine`].

mod contract;
mod limine;
mod memory_map;
mod ownership;
#[cfg(test)]
mod tests;

pub use contract::{
    BOOT_CONTRACT, BootContract, BootContractSlot, BootDiagnostic, BootError, BootFeatures,
    BootModule, BootModuleList, BootloaderInfo, BoundedBytes, BoundedDiagnostics,
    CONTRACT_VERSION_MAJOR, CONTRACT_VERSION_MINOR, CapacityKind, ContractVersion, FirmwareLocator,
    FirmwareLocatorKind, FramebufferInfo, KernelImageInfo, MAX_BOOT_MODULES,
    MAX_BOOTLOADER_NAME_BYTES, MAX_BOOTLOADER_VERSION_BYTES, MAX_CMDLINE_BYTES, MAX_DIAGNOSTICS,
    MAX_MODULE_NAME_BYTES, MAX_NORMALIZED_REGIONS, MAX_RAW_MEMORY_MAP_ENTRIES,
    MAX_RESERVATION_RECORDS, PhysAddrWidth, PhysRange, probe_phys_addr_width, published_contract,
};
pub use limine::publish_from_limine_requests;
pub use memory_map::{
    MemoryClass, NormalizedMemoryMap, NormalizedMemoryRegion, RawMemoryRegion, ReservationKind,
    ReservationOverlay, normalize_memory_map, normalize_memory_map_into,
};
pub use ownership::{
    ConsumerId, MAX_OWNERSHIP_RECORDS, OwnerClass, OwnershipInventory, OwnershipRecord,
    ResourceKind,
};
