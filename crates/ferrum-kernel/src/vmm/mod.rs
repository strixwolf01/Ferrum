// SPDX-License-Identifier: GPL-2.0-or-later

//! Virtual Memory Manager and Address Space subsystem (`WP-05`, `AC-03`).

pub mod address_space;
pub mod fault;
pub mod paging;
#[cfg(test)]
mod tests;

pub use address_space::{
    AddressSpaceHandle, AddressSpacePin, AddressSpaceRef, AddressSpaceState, KERNEL_MMIO_BASE,
    KERNEL_MMIO_FB_VA, KERNEL_MMIO_IOAPIC_VA, KERNEL_MMIO_LAPIC_VA, KERNEL_VMM, KernelLayoutInfo,
    MAX_ADDRESS_SPACES, MAX_DISCOVERED_MMIO, MAX_KERNEL_PT_FRAMES, MAX_MAPPINGS_PER_SPACE,
    MAX_PT_FRAMES_PER_SPACE, MAX_USER_COPY_LEN, MAX_USER_COPY_PAGES, MAX_USER_COPY_PINS,
    MappingRecord, PlatformMmioRegion, UserCopyPin, VmmManager, VmmSlot, VmmStats,
};
pub use fault::{PageFaultClass, PageFaultInfo, classify_page_fault};
pub use paging::{
    CacheMode, HardwareTlb, HhdmPageAccessor, KERNEL_HALF_BASE, MapPermissions, PAGE_SIZE,
    PTE_CACHE_DISABLE, PTE_GLOBAL, PTE_HUGE_PAGE, PTE_NO_EXECUTE, PTE_PRESENT, PTE_USER,
    PTE_WRITABLE, PTE_WRITE_THROUGH, PageTable, PageTableEntry, PhysPageAccessor, USER_HALF_END,
    VirtAddr, VirtRange, VmmError,
};
