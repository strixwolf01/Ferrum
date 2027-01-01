// SPDX-License-Identifier: GPL-2.0-or-later

//! Build-then-publish Address Space lifecycle, 4-level page-table management,
//! CR3/TLB protocol, failure-safe transactions, and VMM->PMM reclamation (`WP-05`, `AC-03`).

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use crate::boot::{BootContract, MemoryClass, PhysAddrWidth, PhysRange};
use crate::pmm::{
    FrameExtentHandle, KERNEL_PMM, PmmAllocator, PreservedReclaim, ReclaimOutcome,
    ReclamationEvidence,
};
use crate::sync::{LockRank, SyncError, TaskLock};

use super::paging::{
    HardwareTlb, KERNEL_HALF_BASE, MapPermissions, PAGE_SIZE, PageTableEntry, PhysPageAccessor,
    VirtAddr, VirtRange, VmmError,
};

pub const MAX_ADDRESS_SPACES: usize = 16;
pub const MAX_MAPPINGS_PER_SPACE: usize = 64;
pub const MAX_PT_FRAMES_PER_SPACE: usize = 64;
pub const MAX_KERNEL_PT_FRAMES: usize = 512;
pub const MAX_PAGES_PER_TX: usize = 64;
pub const MAX_USER_COPY_LEN: usize = 512;
pub const MAX_USER_COPY_PAGES: usize = 2;
pub const MAX_USER_COPY_PINS: u16 = 16;

static NEXT_VMM_ID: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressSpaceState {
    Empty,
    PrivateBuilding,
    Published,
    Closing,
    Quarantined,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KernelLayoutInfo {
    pub text: VirtRange,
    pub rodata: VirtRange,
    pub data: VirtRange,
    pub kernel_phys_base: u64,
    pub kernel_virt_base: u64,
    pub hhdm_offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingRecord {
    pub vrange: VirtRange,
    pub phys_start: u64,
    pub perms: MapPermissions,
    pub active: bool,
    pub backing_allocator_id: u32,
    pub backing_slot_idx: u16,
    pub backing_generation: u32,
    pub pin_held: bool,
    pub copy_pins: u16,
}

impl MappingRecord {
    const fn empty() -> Self {
        Self {
            vrange: match VirtRange::from_base_pages(0x1000, 1) {
                Ok(r) => r,
                Err(_) => panic!("valid dummy range"),
            },
            phys_start: 0,
            perms: MapPermissions::KERNEL_R,
            active: false,
            backing_allocator_id: 0,
            backing_slot_idx: 0,
            backing_generation: 0,
            pin_held: false,
            copy_pins: 0,
        }
    }
}

/// Move-only user-copy mapping pin (`WP-10-DESIGN.md` §6.1).
/// Blocks `unmap_user_range`, `protect_user_range`, `unmap_and_reclaim_backing`,
/// and `AddressSpace::destroy` while held.
#[derive(Debug, PartialEq, Eq)]
pub struct UserCopyPin {
    vmm_id: u32,
    slot_idx: u16,
    generation: u32,
    mapping_indices: [u16; MAX_USER_COPY_PAGES],
    count: u8,
    start: u64,
    len: usize,
}

impl UserCopyPin {
    pub const fn start(&self) -> u64 {
        self.start
    }

    pub const fn end(&self) -> u64 {
        self.start + self.len as u64
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn count(&self) -> usize {
        self.count as usize
    }
}

/// Move-only execution reference pinning an `AddressSpace` while a `Thread`
/// can reference it (`AC-02 §4, §6`). Cannot be copied or fabricated; must be
/// explicitly returned to [`VmmManager::unpin_for_thread`].
#[derive(Debug, PartialEq, Eq)]
pub struct AddressSpacePin {
    vmm_id: u32,
    slot_idx: u16,
    generation: u32,
    root_phys: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressSpaceRef {
    pub vmm_id: u32,
    pub slot_idx: u16,
    pub generation: u32,
    pub root_phys: u64,
}

impl AddressSpacePin {
    pub const fn as_ref_descriptor(&self) -> AddressSpaceRef {
        AddressSpaceRef {
            vmm_id: self.vmm_id,
            slot_idx: self.slot_idx,
            generation: self.generation,
            root_phys: self.root_phys,
        }
    }

    pub const fn vmm_id(&self) -> u32 {
        self.vmm_id
    }

    pub const fn slot_idx(&self) -> u16 {
        self.slot_idx
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    pub const fn root_phys(&self) -> u64 {
        self.root_phys
    }

    #[cfg(test)]
    pub(crate) const fn new_for_test(
        vmm_id: u32,
        slot_idx: u16,
        generation: u32,
        root_phys: u64,
    ) -> Self {
        Self {
            vmm_id,
            slot_idx,
            generation,
            root_phys,
        }
    }
}

/// Move-only Address Space handle with VMM identity, slot index, and generation.
#[derive(Debug, PartialEq, Eq)]
pub struct AddressSpaceHandle {
    vmm_id: u32,
    slot_idx: u16,
    generation: u32,
    root_phys: PhysRange,
}

impl AddressSpaceHandle {
    pub const fn root_phys(&self) -> PhysRange {
        self.root_phys
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    pub const fn slot_idx(&self) -> u16 {
        self.slot_idx
    }

    #[cfg(test)]
    pub(crate) const fn vmm_id(&self) -> u32 {
        self.vmm_id
    }
}

struct AddressSpaceSlot {
    state: AddressSpaceState,
    generation: u32,
    thread_refs: u16,
    total_copy_pins: u16,
    root_frame: Option<FrameExtentHandle>,
    pt_frames: [Option<FrameExtentHandle>; MAX_PT_FRAMES_PER_SPACE],
    pt_len: usize,
    mappings: [MappingRecord; MAX_MAPPINGS_PER_SPACE],
    mapping_len: usize,
}

impl AddressSpaceSlot {
    const fn empty() -> Self {
        Self {
            state: AddressSpaceState::Empty,
            generation: 1,
            thread_refs: 0,
            total_copy_pins: 0,
            root_frame: None,
            pt_frames: [const { None }; MAX_PT_FRAMES_PER_SPACE],
            pt_len: 0,
            mappings: [MappingRecord::empty(); MAX_MAPPINGS_PER_SPACE],
            mapping_len: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmmStats {
    pub kernel_root_phys: u64,
    pub kernel_pt_frame_count: usize,
    pub active_space_count: usize,
    pub active_slot: Option<usize>,
}

pub struct VmmManager {
    vmm_id: u32,
    initialized: bool,
    phys_addr_width: PhysAddrWidth,
    nx_enabled: bool,
    kernel_root_frame: Option<FrameExtentHandle>,
    kernel_root_phys: u64,
    kernel_pt_frames: [Option<FrameExtentHandle>; MAX_KERNEL_PT_FRAMES],
    kernel_pt_len: usize,
    active_slot: Option<usize>,
    spaces: [AddressSpaceSlot; MAX_ADDRESS_SPACES],
}

/// Dedicated canonical upper-half window for platform MMIO (disjoint from HHDM & Kernel ELF).
pub const KERNEL_MMIO_BASE: u64 = 0xFFFF_FF00_0000_0000;
pub const KERNEL_MMIO_LAPIC_VA: u64 = KERNEL_MMIO_BASE;
pub const KERNEL_MMIO_IOAPIC_VA: u64 = KERNEL_MMIO_BASE + PAGE_SIZE;
/// Dedicated canonical upper-half window for validated GOP framebuffer MMIO (`FNC-V-03`).
/// Offset 1 MiB above LAPIC/IOAPIC pages, disjoint from HHDM and Kernel ELF.
pub const KERNEL_MMIO_FB_VA: u64 = KERNEL_MMIO_BASE + 0x0010_0000;
/// Temporary lower-half 4 KiB RO+NX window (`PML4[0] -> PDPT[0] -> PD[0] -> PT[1]`)
/// used strictly inside `init_kernel_space_with_discovery` before `VmmReady`, then torn down.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
const TEMP_BOOTSTRAP_READ_VA: u64 = PAGE_SIZE;

/// Maximum platform MMIO regions returned by pre-`VmmReady` discovery (`LAPIC` + `IOAPIC`).
/// One LAPIC page plus one page for each bounded MADT I/O APIC entry.
pub const MAX_DISCOVERED_MMIO: usize = 1 + crate::platform::MAX_IOAPICS;

/// Validated platform MMIO range mapped Strong Uncacheable (`UC`, RW+NX, U=0)
/// before initial `CR3` activation (`TLB-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformMmioRegion {
    pub virt_base: u64,
    pub phys_base: u64,
    pub page_count: u64,
}

impl VmmManager {
    pub const fn uninit() -> Self {
        Self {
            vmm_id: 0,
            initialized: false,
            phys_addr_width: match PhysAddrWidth::new(36) {
                Ok(w) => w,
                Err(_) => panic!("valid baseline width"),
            },
            nx_enabled: false,
            kernel_root_frame: None,
            kernel_root_phys: 0,
            kernel_pt_frames: [const { None }; MAX_KERNEL_PT_FRAMES],
            kernel_pt_len: 0,
            active_slot: None,
            spaces: [const { AddressSpaceSlot::empty() }; MAX_ADDRESS_SPACES],
        }
    }

    /// Initializes the Kernel-owned 4-level root page table from `BootContract` and `layout`,
    /// then switches `CR3` to it. Fails closed if hardware NX or CR0.WP is not enabled.
    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
    ) -> Result<VmmStats, VmmError> {
        self.init_kernel_space_with_mmio(
            pmm,
            mem,
            tlb,
            contract,
            layout,
            nx_enabled,
            wp_enabled,
            &[],
        )
    }

    /// Initializes the Kernel-owned 4-level root page table including validated Strong
    /// Uncacheable (`UC`) platform MMIO mappings installed *before* initial `CR3` activation
    /// so shared upper-half Kernel mappings remain immutable after `VmmReady` (`TLB-004`).
    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space_with_mmio(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
        mmio: &[PlatformMmioRegion],
    ) -> Result<VmmStats, VmmError> {
        self.init_kernel_space_with_discovery(
            pmm,
            mem,
            tlb,
            contract,
            layout,
            nx_enabled,
            wp_enabled,
            mmio,
            |_read_phys| {
                (
                    (),
                    [PlatformMmioRegion {
                        virt_base: 0,
                        phys_base: 0,
                        page_count: 0,
                    }; MAX_DISCOVERED_MMIO],
                    0,
                )
            },
        )
        .map(|(stats, ())| stats)
    }

    /// Initializes the Kernel-owned 4-level root page table with an optional temporary
    /// `RO+NX` 4 KiB physical reader window (active only between `map_hhdm_regions` and
    /// `map_platform_mmio_regions`) for pre-`VmmReady` ACPI/MADT discovery (`TLB-004`).
    ///
    /// Limine v8.7.0 (base rev 3) does not map ACPI/reserved tables in its HHDM; mapping
    /// them one page at a time via a Kernel-owned scratch window avoids touching Limine's
    /// page tables and guarantees `PML4[0]` is empty and all 3 scratch frames are reclaimed
    /// before `VmmReady`.
    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space_with_discovery<T, F>(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
        static_mmio: &[PlatformMmioRegion],
        discover: F,
    ) -> Result<(VmmStats, T), VmmError>
    where
        F: FnOnce(
            &mut dyn FnMut(u64, &mut [u8]) -> Result<(), VmmError>,
        ) -> (T, [PlatformMmioRegion; MAX_DISCOVERED_MMIO], usize),
    {
        if self.initialized {
            return Err(VmmError::AlreadyInitialized);
        }
        if !nx_enabled {
            return Err(VmmError::NxNotSupported);
        }
        if !wp_enabled {
            return Err(VmmError::WriteProtectNotSupported);
        }
        let vmm_id = alloc_vmm_id(&NEXT_VMM_ID)?;
        self.phys_addr_width = contract.phys_addr_width;
        self.nx_enabled = true;

        let root = pmm.allocate_frames(1, 1)?;
        let root_phys = root.start_phys();
        // SAFETY: `root` is a freshly allocated, exclusive 4 KiB PMM frame.
        if let Err(e) = unsafe { mem.page_mut(root_phys) }.map(|pt| pt.zero()) {
            let _ = pmm.rollback_unpublished(root);
            return Err(e);
        }
        self.kernel_root_frame = Some(root);
        self.kernel_root_phys = root_phys;
        self.kernel_pt_len = 0;

        if let Err(e) = self.map_kernel_segments(pmm, mem, layout) {
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        if let Err(e) = self.map_hhdm_regions(pmm, mem, contract, layout.hhdm_offset) {
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        // Run pre-`VmmReady` discovery using a temporary lower-half `RO+NX` 4 KiB window.
        let prev_cr3 = tlb.read_cr3();
        let (scratch_pdpt, scratch_pd, scratch_pt) = match (
            pmm.allocate_frames(1, 1),
            pmm.allocate_frames(1, 1),
            pmm.allocate_frames(1, 1),
        ) {
            (Ok(a), Ok(b), Ok(c)) => (a, b, c),
            (a, b, c) => {
                let first_err = a
                    .as_ref()
                    .err()
                    .or(b.as_ref().err())
                    .or(c.as_ref().err())
                    .copied()
                    .unwrap_or(crate::pmm::PmmError::FragmentedOrExhausted);
                if let Ok(h) = a {
                    let _ = pmm.rollback_unpublished(h);
                }
                if let Ok(h) = b {
                    let _ = pmm.rollback_unpublished(h);
                }
                if let Ok(h) = c {
                    let _ = pmm.rollback_unpublished(h);
                }
                self.rollback_kernel_init(pmm);
                return Err(VmmError::PmmError(first_err));
            }
        };
        let pdpt_phys = scratch_pdpt.start_phys();
        let pd_phys = scratch_pd.start_phys();
        let pt_phys = scratch_pt.start_phys();
        let wire_res = (|| -> Result<(), VmmError> {
            // SAFETY: Scratch frames and `root_phys` are exclusively owned 4 KiB PMM frames.
            unsafe {
                mem.page_mut(pdpt_phys)?.zero();
                mem.page_mut(pd_phys)?.zero();
                mem.page_mut(pt_phys)?.zero();
                mem.page_mut(root_phys)?.entries[0] =
                    PageTableEntry::from_table(pdpt_phys, false, self.phys_addr_width)?;
                mem.page_mut(pdpt_phys)?.entries[0] =
                    PageTableEntry::from_table(pd_phys, false, self.phys_addr_width)?;
                mem.page_mut(pd_phys)?.entries[0] =
                    PageTableEntry::from_table(pt_phys, false, self.phys_addr_width)?;
            }
            Ok(())
        })();
        if let Err(e) = wire_res {
            // SAFETY: `root_phys` is exclusively owned; clear lower-half slot before freeing scratch.
            if let Ok(root_tbl) = unsafe { mem.page_mut(root_phys) } {
                root_tbl.entries[0] = PageTableEntry::EMPTY;
            }
            let _ = pmm.rollback_unpublished(scratch_pt);
            let _ = pmm.rollback_unpublished(scratch_pd);
            let _ = pmm.rollback_unpublished(scratch_pdpt);
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        tlb.write_cr3(root_phys);
        let phys_limit = contract.phys_addr_width.exclusive_limit();
        let nx = self.nx_enabled;
        let width = self.phys_addr_width;
        let (discovered, disc_mmio, disc_len) = {
            let mut reader = |phys_addr: u64, dst: &mut [u8]| -> Result<(), VmmError> {
                if dst.is_empty() {
                    return Ok(());
                }
                let end = phys_addr
                    .checked_add(dst.len() as u64)
                    .ok_or(VmmError::ArithmeticOverflow)?;
                if end > phys_limit {
                    return Err(VmmError::PhysAddressOutOfRange);
                }
                // Reject reads overlapping Kernel image or Usable/Unusable/Device ranges.
                if phys_addr < contract.kernel_image.phys_range.end()
                    && contract.kernel_image.phys_range.start() < end
                {
                    return Err(VmmError::InvalidRange);
                }
                for idx in 0..contract.memory_map.len() {
                    if let Some(reg) = contract.memory_map.get(idx)
                        && matches!(
                            reg.class,
                            MemoryClass::Usable | MemoryClass::Unusable | MemoryClass::Device
                        )
                        && phys_addr < reg.range.end()
                        && reg.range.start() < end
                    {
                        return Err(VmmError::InvalidRange);
                    }
                }
                #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
                {
                    let _ = (nx, width, pt_phys);
                    Err(VmmError::HardwareAccessFailed)
                }
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                {
                    let mut copied = 0usize;
                    while copied < dst.len() {
                        let cur_pa = phys_addr + copied as u64;
                        let page_pa = cur_pa & !(PAGE_SIZE - 1);
                        let in_page = (cur_pa & (PAGE_SIZE - 1)) as usize;
                        let chunk = (PAGE_SIZE as usize - in_page).min(dst.len() - copied);
                        let leaf = PageTableEntry::from_leaf(
                            page_pa,
                            MapPermissions::KERNEL_R,
                            nx,
                            width,
                        )?;
                        // SAFETY: `pt_phys` is our exclusively owned scratch PT for `TEMP_BOOTSTRAP_READ_VA`.
                        unsafe {
                            mem.page_mut(pt_phys)?.entries[1] = leaf;
                        }
                        tlb.invlpg(TEMP_BOOTSTRAP_READ_VA);
                        // SAFETY: `TEMP_BOOTSTRAP_READ_VA` maps `page_pa` RO+NX in the active `root_phys`
                        // and `in_page + chunk <= PAGE_SIZE`.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                (TEMP_BOOTSTRAP_READ_VA + in_page as u64) as *const u8,
                                dst[copied..].as_mut_ptr(),
                                chunk,
                            );
                        }
                        // SAFETY: Unmap temporary PTE immediately after copying this page chunk.
                        unsafe {
                            mem.page_mut(pt_phys)?.entries[1] = PageTableEntry::EMPTY;
                        }
                        tlb.invlpg(TEMP_BOOTSTRAP_READ_VA);
                        copied += chunk;
                    }
                    Ok(())
                }
            };
            discover(&mut reader)
        };

        // Unconditionally clear `PML4[0]`, flush lower-half TLB entries, and reclaim scratch PT frames.
        // SAFETY: `root_phys` is our active exclusively owned Kernel PML4.
        let clear_res = unsafe { mem.page_mut(root_phys) }.map(|root_tbl| {
            root_tbl.entries[0] = PageTableEntry::EMPTY;
        });
        tlb.write_cr3(root_phys);
        let _ = pmm.rollback_unpublished(scratch_pt);
        let _ = pmm.rollback_unpublished(scratch_pd);
        let _ = pmm.rollback_unpublished(scratch_pdpt);
        if let Err(e) = clear_res {
            tlb.write_cr3(prev_cr3);
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        let bounded_disc = disc_len.min(MAX_DISCOVERED_MMIO);
        if let Err(e) = self.map_platform_mmio_regions(pmm, mem, contract, static_mmio, &[]) {
            tlb.write_cr3(prev_cr3);
            self.rollback_kernel_init(pmm);
            return Err(e);
        }
        if let Err(e) = self.map_platform_mmio_regions(
            pmm,
            mem,
            contract,
            &disc_mmio[..bounded_disc],
            static_mmio,
        ) {
            tlb.write_cr3(prev_cr3);
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        self.vmm_id = vmm_id;
        self.initialized = true;
        self.active_slot = None;
        tlb.write_cr3(root_phys);
        if (tlb.read_cr3() & !0xFFF) != root_phys {
            return Err(VmmError::HardwareAccessFailed);
        }
        Ok((self.stats(), discovered))
    }

    fn map_platform_mmio_regions(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        contract: &BootContract,
        mmio: &[PlatformMmioRegion],
        prior_mmio: &[PlatformMmioRegion],
    ) -> Result<(), VmmError> {
        let phys_limit = contract.phys_addr_width.exclusive_limit();
        for (i, reg) in mmio.iter().enumerate() {
            if reg.page_count == 0 {
                return Err(VmmError::ZeroLengthRange);
            }
            if reg.virt_base < KERNEL_MMIO_BASE
                || (reg.virt_base & (PAGE_SIZE - 1)) != 0
                || (reg.phys_base & (PAGE_SIZE - 1)) != 0
            {
                return Err(VmmError::InvalidRange);
            }
            let bytes = reg
                .page_count
                .checked_mul(PAGE_SIZE)
                .ok_or(VmmError::ArithmeticOverflow)?;
            let phys_end = reg
                .phys_base
                .checked_add(bytes)
                .ok_or(VmmError::ArithmeticOverflow)?;
            let virt_end = reg
                .virt_base
                .checked_add(bytes)
                .ok_or(VmmError::ArithmeticOverflow)?;
            if phys_end > phys_limit {
                return Err(VmmError::PhysAddressOutOfRange);
            }
            if virt_end < reg.virt_base {
                return Err(VmmError::ArithmeticOverflow);
            }
            // Refuse physical overlap with the Kernel image.
            let k_range = contract.kernel_image.phys_range;
            if reg.phys_base < k_range.end() && k_range.start() < phys_end {
                return Err(VmmError::InvalidRange);
            }
            // Refuse physical overlap with any HHDM-mapped WriteBack memory class
            // to prevent incompatible WB/UC cache-attribute aliases (`FNC-V-03`).
            for idx in 0..contract.memory_map.len() {
                if let Some(m) = contract.memory_map.get(idx)
                    && matches!(
                        m.class,
                        MemoryClass::Usable
                            | MemoryClass::BootloaderReclaimable
                            | MemoryClass::FirmwareReclaimable
                    )
                    && reg.phys_base < m.range.end()
                    && m.range.start() < phys_end
                {
                    return Err(VmmError::InvalidRange);
                }
            }
            // Refuse physical aliases between MMIO regions in this batch or prior batches.
            for other in prior_mmio.iter().chain(mmio[..i].iter()) {
                let other_bytes = other
                    .page_count
                    .checked_mul(PAGE_SIZE)
                    .ok_or(VmmError::ArithmeticOverflow)?;
                let other_end = other
                    .phys_base
                    .checked_add(other_bytes)
                    .ok_or(VmmError::ArithmeticOverflow)?;
                if reg.phys_base < other_end && other.phys_base < phys_end {
                    return Err(VmmError::InvalidRange);
                }
            }
            for p in 0..reg.page_count {
                let va = reg.virt_base + p * PAGE_SIZE;
                let pa = reg.phys_base + p * PAGE_SIZE;
                self.map_kernel_4k_cached(
                    pmm,
                    mem,
                    va,
                    pa,
                    MapPermissions::KERNEL_RW,
                    super::paging::CacheMode::Uncacheable,
                )?;
            }
        }
        Ok(())
    }

    fn rollback_kernel_init(&mut self, pmm: &mut PmmAllocator) {
        for slot in &mut self.kernel_pt_frames[..self.kernel_pt_len] {
            if let Some(h) = slot.take() {
                let _ = pmm.rollback_unpublished(h);
            }
        }
        self.kernel_pt_len = 0;
        if let Some(root) = self.kernel_root_frame.take() {
            let _ = pmm.rollback_unpublished(root);
        }
        self.kernel_root_phys = 0;
        self.initialized = false;
    }

    fn map_kernel_segments(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        layout: KernelLayoutInfo,
    ) -> Result<(), VmmError> {
        let segments = [
            (layout.text, MapPermissions::KERNEL_RX),
            (layout.rodata, MapPermissions::KERNEL_R),
            (layout.data, MapPermissions::KERNEL_RW),
        ];
        for (vrange, perms) in segments {
            if !vrange.is_kernel_half() {
                return Err(VmmError::InvalidRange);
            }
            let pages = vrange.page_count();
            for p in 0..pages {
                let vaddr = vrange.start() + p * PAGE_SIZE;
                let offset = vaddr
                    .checked_sub(layout.kernel_virt_base)
                    .ok_or(VmmError::InvalidRange)?;
                let phys = layout
                    .kernel_phys_base
                    .checked_add(offset)
                    .ok_or(VmmError::ArithmeticOverflow)?;
                self.map_kernel_4k(pmm, mem, vaddr, phys, perms)?;
            }
        }
        Ok(())
    }

    fn map_hhdm_regions(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        contract: &BootContract,
        hhdm_offset: u64,
    ) -> Result<(), VmmError> {
        for idx in 0..contract.memory_map.len() {
            let Some(reg) = contract.memory_map.get(idx) else {
                continue;
            };
            if !matches!(
                reg.class,
                MemoryClass::Usable
                    | MemoryClass::BootloaderReclaimable
                    | MemoryClass::FirmwareReclaimable
            ) {
                continue;
            }
            let start = (reg.range.start() + (PAGE_SIZE - 1)) & !(PAGE_SIZE - 1);
            let end = reg.range.end() & !(PAGE_SIZE - 1);
            if start >= end {
                continue;
            }
            let pages = (end - start) / PAGE_SIZE;
            for p in 0..pages {
                let phys = start + p * PAGE_SIZE;
                let vaddr = hhdm_offset
                    .checked_add(phys)
                    .ok_or(VmmError::ArithmeticOverflow)?;
                if vaddr < KERNEL_HALF_BASE {
                    return Err(VmmError::NonCanonicalAddress);
                }
                self.map_kernel_4k(pmm, mem, vaddr, phys, MapPermissions::KERNEL_RW)?;
            }
        }
        Ok(())
    }

    fn map_kernel_4k(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        vaddr_u64: u64,
        phys: u64,
        perms: MapPermissions,
    ) -> Result<(), VmmError> {
        self.map_kernel_4k_cached(
            pmm,
            mem,
            vaddr_u64,
            phys,
            perms,
            super::paging::CacheMode::WriteBack,
        )
    }

    fn map_kernel_4k_cached(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        vaddr_u64: u64,
        phys: u64,
        perms: MapPermissions,
        cache: super::paging::CacheMode,
    ) -> Result<(), VmmError> {
        let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
        let root_phys = self.kernel_root_phys;
        let width = self.phys_addr_width;
        let nx = self.nx_enabled;

        let pdpt_phys = Self::ensure_table_level(
            root_phys,
            vaddr.pml4_index(),
            false,
            width,
            pmm,
            mem,
            &mut self.kernel_pt_frames,
            &mut self.kernel_pt_len,
        )?;
        let pd_phys = Self::ensure_table_level(
            pdpt_phys,
            vaddr.pdpt_index(),
            false,
            width,
            pmm,
            mem,
            &mut self.kernel_pt_frames,
            &mut self.kernel_pt_len,
        )?;
        let pt_phys = Self::ensure_table_level(
            pd_phys,
            vaddr.pd_index(),
            false,
            width,
            pmm,
            mem,
            &mut self.kernel_pt_frames,
            &mut self.kernel_pt_len,
        )?;

        let leaf = PageTableEntry::from_leaf_cached(phys, perms, cache, nx, width)?;
        // SAFETY: `pt_phys` is a valid Kernel-owned 4 KiB page-table frame.
        let pt = unsafe { mem.page_mut(pt_phys) }?;
        if pt.entries[vaddr.pt_index()].is_present() {
            return Err(VmmError::AlreadyMapped);
        }
        pt.entries[vaddr.pt_index()] = leaf;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_table_level<const N: usize>(
        parent_phys: u64,
        index: usize,
        user_accessible: bool,
        width: PhysAddrWidth,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        pt_frames: &mut [Option<FrameExtentHandle>; N],
        pt_len: &mut usize,
    ) -> Result<u64, VmmError> {
        // SAFETY: `parent_phys` is a VMM-owned 4 KiB page-table frame.
        let entry = unsafe { mem.page_ref(parent_phys) }?.entries[index];
        if entry.is_present() {
            return Ok(entry.phys_addr());
        }
        if *pt_len >= N {
            return Err(VmmError::PtFrameCapacityExhausted);
        }
        let child = pmm.allocate_frames(1, 1)?;
        let child_phys = child.start_phys();
        // SAFETY: `child` is freshly allocated and exclusively owned.
        if let Err(e) = unsafe { mem.page_mut(child_phys) }.map(|pt| pt.zero()) {
            let _ = pmm.rollback_unpublished(child);
            return Err(e);
        }
        let pte = match PageTableEntry::from_table(child_phys, user_accessible, width) {
            Ok(p) => p,
            Err(e) => {
                let _ = pmm.rollback_unpublished(child);
                return Err(e);
            }
        };
        // SAFETY: `parent_phys` is exclusively held by `VmmManager`.
        if let Err(e) = unsafe { mem.page_mut(parent_phys) }.map(|p| p.entries[index] = pte) {
            let _ = pmm.rollback_unpublished(child);
            return Err(e);
        }
        pt_frames[*pt_len] = Some(child);
        *pt_len += 1;
        Ok(child_phys)
    }

    /// Creates a new private Address Space inheriting immutable Kernel upper-half PML4 entries.
    pub fn create_address_space(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
    ) -> Result<AddressSpaceHandle, VmmError> {
        if !self.initialized {
            return Err(VmmError::NotInitialized);
        }
        let slot_idx = self
            .spaces
            .iter()
            .position(|s| matches!(s.state, AddressSpaceState::Empty))
            .ok_or(VmmError::AddressSpaceCapacityExhausted)?;

        let root = pmm.allocate_frames(1, 1)?;
        let root_phys = root.start_phys();
        let root_range = root.range();

        let copy_res = (|| -> Result<(), VmmError> {
            let mut upper = [PageTableEntry::EMPTY; 256];
            // SAFETY: `kernel_root_phys` is valid and owned by `VmmManager`.
            let k_pml4 = unsafe { mem.page_ref(self.kernel_root_phys) }?;
            upper.copy_from_slice(&k_pml4.entries[256..512]);
            // SAFETY: `root_phys` is freshly allocated and exclusive.
            let dst = unsafe { mem.page_mut(root_phys) }?;
            dst.zero();
            dst.entries[256..512].copy_from_slice(&upper);
            Ok(())
        })();
        if let Err(e) = copy_res {
            let _ = pmm.rollback_unpublished(root);
            return Err(e);
        }

        let slot_gen = self.spaces[slot_idx].generation;
        self.spaces[slot_idx].state = AddressSpaceState::PrivateBuilding;
        self.spaces[slot_idx].root_frame = Some(root);
        self.spaces[slot_idx].pt_len = 0;
        self.spaces[slot_idx].mapping_len = 0;

        Ok(AddressSpaceHandle {
            vmm_id: self.vmm_id,
            slot_idx: slot_idx as u16,
            generation: slot_gen,
            root_phys: root_range,
        })
    }

    /// Maps a user-half virtual range backed by a validated, pinned PMM [`FrameExtentHandle`].
    /// Rejects Kernel upper-half ranges, supervisor-only permissions, overlaps, and invalid extents.
    #[allow(clippy::too_many_arguments)]
    pub fn map_user_range(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
        backing: &FrameExtentHandle,
        backing_offset_frames: u64,
        perms: MapPermissions,
    ) -> Result<(), VmmError> {
        if vrange.is_kernel_half() {
            return Err(VmmError::ProtectedKernelRange);
        }
        if !perms.user {
            return Err(VmmError::SupervisorPermissionInUserSpace);
        }
        perms.validate()?;

        let pages = vrange.page_count();
        if pages > MAX_PAGES_PER_TX as u64 {
            return Err(VmmError::InvalidRange);
        }
        let end_frame_offset = backing_offset_frames
            .checked_add(pages)
            .ok_or(VmmError::ArithmeticOverflow)?;
        if end_frame_offset > backing.frame_count() {
            return Err(VmmError::InvalidRange);
        }
        let offset_bytes = backing_offset_frames
            .checked_mul(PAGE_SIZE)
            .ok_or(VmmError::ArithmeticOverflow)?;
        let phys_start = backing
            .start_phys()
            .checked_add(offset_bytes)
            .ok_or(VmmError::ArithmeticOverflow)?;

        let idx = self.validate_handle(handle)?;
        if !matches!(
            self.spaces[idx].state,
            AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
        ) {
            return Err(VmmError::InvalidLifecycleState);
        }
        if self.spaces[idx].mapping_len >= MAX_MAPPINGS_PER_SPACE {
            return Err(VmmError::MappingCapacityExhausted);
        }
        for m in self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
        {
            if m.active && m.vrange.overlaps(vrange) {
                return Err(VmmError::AlreadyMapped);
            }
        }

        // Validate and pin the backing extent before mutating any page table.
        pmm.pin(backing)?;

        let root_phys = handle.root_phys.start();
        let width = self.phys_addr_width;
        let nx = self.nx_enabled;

        for (mapped_pages, p) in (0..pages).enumerate() {
            let vaddr_u64 = vrange.start() + p * PAGE_SIZE;
            let phys = phys_start + p * PAGE_SIZE;
            let res = (|| -> Result<(), VmmError> {
                let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
                let pdpt_phys = Self::ensure_table_level(
                    root_phys,
                    vaddr.pml4_index(),
                    true,
                    width,
                    pmm,
                    mem,
                    &mut self.spaces[idx].pt_frames,
                    &mut self.spaces[idx].pt_len,
                )?;
                let pd_phys = Self::ensure_table_level(
                    pdpt_phys,
                    vaddr.pdpt_index(),
                    true,
                    width,
                    pmm,
                    mem,
                    &mut self.spaces[idx].pt_frames,
                    &mut self.spaces[idx].pt_len,
                )?;
                let pt_phys = Self::ensure_table_level(
                    pd_phys,
                    vaddr.pd_index(),
                    true,
                    width,
                    pmm,
                    mem,
                    &mut self.spaces[idx].pt_frames,
                    &mut self.spaces[idx].pt_len,
                )?;
                let leaf = PageTableEntry::from_leaf(phys, perms, nx, width)?;
                // SAFETY: `pt_phys` is owned by `self.spaces[idx]`.
                let pt = unsafe { mem.page_mut(pt_phys) }?;
                if pt.entries[vaddr.pt_index()].is_present() {
                    return Err(VmmError::AlreadyMapped);
                }
                pt.entries[vaddr.pt_index()] = leaf;
                Ok(())
            })();

            if let Err(e) = res {
                let is_active = self.active_slot == Some(idx);
                let mut rollback_ok = true;
                for r in 0..mapped_pages {
                    let rv = vrange.start() + (r as u64) * PAGE_SIZE;
                    if Self::write_leaf_pte_restore(mem, root_phys, rv, PageTableEntry::EMPTY)
                        .is_err()
                    {
                        rollback_ok = false;
                        break;
                    }
                    if is_active {
                        tlb.invlpg(rv);
                    }
                }
                if rollback_ok && pmm.unpin(backing).is_ok() {
                    return Err(e);
                }
                // Rollback or unpin failed: quarantine space and retain pin + mapping ownership.
                self.spaces[idx].state = AddressSpaceState::Quarantined;
                let m_idx = self.spaces[idx].mapping_len;
                self.spaces[idx].mappings[m_idx] = MappingRecord {
                    vrange,
                    phys_start,
                    perms,
                    active: true,
                    backing_allocator_id: backing.allocator_id(),
                    backing_slot_idx: backing.slot_idx(),
                    backing_generation: backing.generation(),
                    pin_held: true,
                    copy_pins: 0,
                };
                self.spaces[idx].mapping_len += 1;
                return Err(e);
            }
        }

        let m_idx = self.spaces[idx].mapping_len;
        self.spaces[idx].mappings[m_idx] = MappingRecord {
            vrange,
            phys_start,
            perms,
            active: true,
            backing_allocator_id: backing.allocator_id(),
            backing_slot_idx: backing.slot_idx(),
            backing_generation: backing.generation(),
            pin_held: true,
            copy_pins: 0,
        };
        self.spaces[idx].mapping_len += 1;

        if self.active_slot == Some(idx) {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }
        Ok(())
    }

    /// Failure-safe multi-page permission transition (`W^X` and user-only enforced).
    /// Restores all modified PTEs on partial failure or quarantines the Address Space.
    pub fn protect_user_range(
        &mut self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
        new_perms: MapPermissions,
    ) -> Result<(), VmmError> {
        if vrange.is_kernel_half() {
            return Err(VmmError::ProtectedKernelRange);
        }
        if !new_perms.user {
            return Err(VmmError::SupervisorPermissionInUserSpace);
        }
        new_perms.validate()?;
        let pages = vrange.page_count();
        if pages > MAX_PAGES_PER_TX as u64 {
            return Err(VmmError::InvalidRange);
        }
        let idx = self.validate_handle(handle)?;
        if !matches!(
            self.spaces[idx].state,
            AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
        ) {
            return Err(VmmError::InvalidLifecycleState);
        }

        let rec_idx = self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
            .position(|m| m.active && m.vrange == vrange)
            .ok_or(VmmError::NotMapped)?;

        if self.spaces[idx].mappings[rec_idx].copy_pins > 0 {
            return Err(VmmError::AddressSpaceActive);
        }

        let root_phys = handle.root_phys.start();
        let mut old_ptes = [PageTableEntry::EMPTY; MAX_PAGES_PER_TX];
        for (p_idx, old_slot) in old_ptes.iter_mut().take(pages as usize).enumerate() {
            let vaddr_u64 = vrange.start() + (p_idx as u64) * PAGE_SIZE;
            *old_slot = Self::read_existing_leaf_pte(mem, root_phys, vaddr_u64)?;
        }

        let is_active = self.active_slot == Some(idx);
        for (done, p_slot) in old_ptes.iter().take(pages as usize).enumerate() {
            let vaddr_u64 = vrange.start() + (done as u64) * PAGE_SIZE;
            let phys = p_slot.phys_addr();
            let leaf =
                PageTableEntry::from_leaf(phys, new_perms, self.nx_enabled, self.phys_addr_width)?;
            if let Err(e) = Self::write_existing_leaf_pte(mem, root_phys, vaddr_u64, leaf) {
                for (r_idx, orig) in old_ptes.iter().take(done).enumerate() {
                    let r_vaddr = vrange.start() + (r_idx as u64) * PAGE_SIZE;
                    if Self::write_leaf_pte_restore(mem, root_phys, r_vaddr, *orig).is_err() {
                        self.spaces[idx].state = AddressSpaceState::Quarantined;
                        return Err(e);
                    }
                    if is_active {
                        tlb.invlpg(r_vaddr);
                    }
                }
                return Err(e);
            }
        }
        self.spaces[idx].mappings[rec_idx].perms = new_perms;

        if is_active {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }
        Ok(())
    }

    /// Failure-safe multi-page unmap releasing this mapping's PMM pin only after
    /// all PTEs are cleared and (if active) `invlpg` has completed.
    pub fn unmap_user_range(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
    ) -> Result<bool, VmmError> {
        if vrange.is_kernel_half() {
            return Err(VmmError::ProtectedKernelRange);
        }
        let pages = vrange.page_count();
        if pages > MAX_PAGES_PER_TX as u64 {
            return Err(VmmError::InvalidRange);
        }
        let idx = self.validate_handle(handle)?;
        if !matches!(
            self.spaces[idx].state,
            AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
        ) {
            return Err(VmmError::InvalidLifecycleState);
        }

        let rec_idx = self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
            .position(|m| m.active && m.vrange == vrange)
            .ok_or(VmmError::NotMapped)?;

        if self.spaces[idx].mappings[rec_idx].copy_pins > 0 {
            return Err(VmmError::AddressSpaceActive);
        }

        let root_phys = handle.root_phys.start();
        let mut old_ptes = [PageTableEntry::EMPTY; MAX_PAGES_PER_TX];
        for (p_idx, old_slot) in old_ptes.iter_mut().take(pages as usize).enumerate() {
            let vaddr_u64 = vrange.start() + (p_idx as u64) * PAGE_SIZE;
            *old_slot = Self::read_existing_leaf_pte(mem, root_phys, vaddr_u64)?;
        }

        let is_active = self.active_slot == Some(idx);
        for done in 0..(pages as usize) {
            let vaddr_u64 = vrange.start() + (done as u64) * PAGE_SIZE;
            if let Err(e) =
                Self::write_existing_leaf_pte(mem, root_phys, vaddr_u64, PageTableEntry::EMPTY)
            {
                for (r_idx, orig) in old_ptes.iter().take(done).enumerate() {
                    let r_vaddr = vrange.start() + (r_idx as u64) * PAGE_SIZE;
                    if Self::write_leaf_pte_restore(mem, root_phys, r_vaddr, *orig).is_err() {
                        self.spaces[idx].state = AddressSpaceState::Quarantined;
                        return Err(e);
                    }
                    if is_active {
                        tlb.invlpg(r_vaddr);
                    }
                }
                return Err(e);
            }
        }

        if is_active {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }

        self.spaces[idx].mappings[rec_idx].active = false;
        let rec = self.spaces[idx].mappings[rec_idx];
        if rec.pin_held {
            if let Err(e) = pmm.unpin_by_identity(
                rec.backing_allocator_id,
                rec.backing_slot_idx,
                rec.backing_generation,
            ) {
                self.spaces[idx].state = AddressSpaceState::Quarantined;
                return Err(VmmError::PmmError(e));
            }
            self.spaces[idx].mappings[rec_idx].pin_held = false;
        }
        Ok(is_active)
    }

    /// Atomically unmaps `vrange` from `handle`, verifies `backing` matches the
    /// exact unmapped relationship, and submits VMM-derived reclamation proof to PMM
    /// (freeing only if active TLB invalidation ran AND zero pins remain).
    pub fn unmap_and_reclaim_backing(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
        backing: FrameExtentHandle,
    ) -> Result<ReclaimOutcome, VmmError> {
        let idx = self.validate_handle(handle)?;
        let rec = self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
            .find(|m| m.active && m.vrange == vrange)
            .copied()
            .ok_or(VmmError::NotMapped)?;

        if rec.backing_allocator_id != backing.allocator_id()
            || rec.backing_slot_idx != backing.slot_idx()
            || rec.backing_generation != backing.generation()
        {
            return Err(VmmError::InvalidHandle);
        }

        let tlb_invalidated = self.unmap_user_range(pmm, mem, tlb, handle, vrange)?;
        let remaining_pins = pmm.pin_count(&backing)?;
        let evidence = if tlb_invalidated && remaining_pins == 0 {
            ReclamationEvidence::from_trusted_vmm_teardown(true, true, true, true)
        } else {
            ReclamationEvidence::uncertain()
        };
        Ok(pmm.reclaim_or_quarantine(backing, evidence)?)
    }

    /// Validates and transitions `PrivateBuilding -> Published` (`MEM-002`).
    pub fn publish(
        &mut self,
        mem: &dyn PhysPageAccessor,
        handle: &AddressSpaceHandle,
    ) -> Result<(), VmmError> {
        let idx = self.validate_handle(handle)?;
        if self.spaces[idx].state != AddressSpaceState::PrivateBuilding {
            return Err(VmmError::InvalidLifecycleState);
        }
        // SAFETY: Both PML4 frames are owned by `VmmManager`.
        let k_pml4 = unsafe { mem.page_ref(self.kernel_root_phys) }?;
        // SAFETY: `handle.root_phys` is owned by `self.spaces[idx]`.
        let u_pml4 = unsafe { mem.page_ref(handle.root_phys.start()) }?;
        if k_pml4.entries[256..512] != u_pml4.entries[256..512] {
            return Err(VmmError::ProtectedKernelRange);
        }
        for m in self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
        {
            if m.active {
                m.perms.validate()?;
                if !m.perms.user {
                    return Err(VmmError::SupervisorPermissionInUserSpace);
                }
                if m.vrange.is_kernel_half() {
                    return Err(VmmError::ProtectedKernelRange);
                }
            }
        }
        self.spaces[idx].state = AddressSpaceState::Published;
        Ok(())
    }

    /// Activates a `Published` Address Space in `CR3`.
    pub fn activate(
        &mut self,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
    ) -> Result<(), VmmError> {
        let idx = self.validate_handle(handle)?;
        if self.spaces[idx].state != AddressSpaceState::Published {
            return Err(VmmError::NotPublished);
        }

        let root_phys = handle.root_phys.start();
        tlb.write_cr3(root_phys);
        self.active_slot = Some(idx);
        Ok(())
    }

    /// Switches `CR3` back to the Kernel-owned root Address Space.
    pub fn deactivate_to_kernel(&mut self, tlb: &dyn HardwareTlb) -> Result<(), VmmError> {
        if !self.initialized {
            return Err(VmmError::NotInitialized);
        }
        tlb.write_cr3(self.kernel_root_phys);
        self.active_slot = None;
        Ok(())
    }

    /// Retains a move-only Thread execution reference (`AddressSpacePin`) on `handle`,
    /// preventing `destroy()` while any Thread still references this Address Space (`AC-02 §4, §6`).
    pub fn pin_for_thread(
        &mut self,
        handle: &AddressSpaceHandle,
    ) -> Result<AddressSpacePin, VmmError> {
        let idx = self.validate_handle(handle)?;
        if self.spaces[idx].state != AddressSpaceState::Published {
            return Err(VmmError::InvalidLifecycleState);
        }
        self.spaces[idx].thread_refs = self.spaces[idx]
            .thread_refs
            .checked_add(1)
            .ok_or(VmmError::MappingCapacityExhausted)?;
        Ok(AddressSpacePin {
            vmm_id: self.vmm_id,
            slot_idx: handle.slot_idx,
            generation: handle.generation,
            root_phys: handle.root_phys.start(),
        })
    }

    /// Releases a move-only [`AddressSpacePin`], validating VMM identity, slot,
    /// generation, and root physical address. Returns the unconsumed pin on any
    /// failure without modifying either manager's `thread_refs`.
    pub fn unpin_for_thread(
        &mut self,
        pin: AddressSpacePin,
    ) -> Result<(), (VmmError, AddressSpacePin)> {
        if !self.initialized {
            return Err((VmmError::NotInitialized, pin));
        }
        if pin.vmm_id != self.vmm_id {
            return Err((VmmError::InvalidLifecycleState, pin));
        }
        let idx = pin.slot_idx as usize;
        if idx >= MAX_ADDRESS_SPACES {
            return Err((VmmError::InvalidLifecycleState, pin));
        }
        if self.spaces[idx].generation != pin.generation {
            return Err((VmmError::InvalidLifecycleState, pin));
        }
        let actual_root = self.spaces[idx]
            .root_frame
            .as_ref()
            .map(|h| h.range().start());
        if actual_root != Some(pin.root_phys) {
            return Err((VmmError::InvalidLifecycleState, pin));
        }
        let Some(next) = self.spaces[idx].thread_refs.checked_sub(1) else {
            return Err((VmmError::InvalidLifecycleState, pin));
        };
        self.spaces[idx].thread_refs = next;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn thread_refs_for_test(&self, handle: &AddressSpaceHandle) -> Option<u16> {
        let idx = handle.slot_idx as usize;
        if idx < MAX_ADDRESS_SPACES && self.spaces[idx].generation == handle.generation {
            Some(self.spaces[idx].thread_refs)
        } else {
            None
        }
    }

    /// Validates and pins the user-space mappings covering `[start, start + len)`
    /// for fault-contained user-copy (`WP-10-DESIGN.md` §6.1).
    pub fn pin_user_copy_range(
        &mut self,
        handle: &AddressSpaceHandle,
        start: u64,
        len: usize,
        write_required: bool,
    ) -> Result<UserCopyPin, VmmError> {
        let idx = self.validate_handle(handle)?;
        self.pin_user_copy_range_inner(idx, start, len, write_required)
    }

    /// Variant for syscall execution using a Thread's [`AddressSpaceRef`] extracted
    /// under `THREAD (55)` and immediately dropped before acquiring `VMM (10)`
    /// (preserving `VMM (10) < THREAD (55)` lock order with zero global pin state).
    pub fn pin_user_copy_range_by_ref(
        &mut self,
        as_ref: AddressSpaceRef,
        start: u64,
        len: usize,
        write_required: bool,
    ) -> Result<UserCopyPin, VmmError> {
        if as_ref.vmm_id != self.vmm_id {
            return Err(VmmError::ForeignHandle);
        }
        let idx = as_ref.slot_idx as usize;
        if idx >= MAX_ADDRESS_SPACES
            || self.spaces[idx].generation != as_ref.generation
            || self.spaces[idx].root_frame.as_ref().map(|h| h.start_phys())
                != Some(as_ref.root_phys)
        {
            return Err(VmmError::StaleHandle);
        }
        if self.spaces[idx].thread_refs == 0 {
            return Err(VmmError::StaleHandle);
        }
        self.pin_user_copy_range_inner(idx, start, len, write_required)
    }

    /// Variant for syscall execution holding only a Thread's [`AddressSpacePin`].
    pub fn pin_user_copy_range_by_pin(
        &mut self,
        pin: &AddressSpacePin,
        start: u64,
        len: usize,
        write_required: bool,
    ) -> Result<UserCopyPin, VmmError> {
        if pin.vmm_id != self.vmm_id {
            return Err(VmmError::ForeignHandle);
        }
        let idx = pin.slot_idx as usize;
        if idx >= MAX_ADDRESS_SPACES || self.spaces[idx].generation != pin.generation {
            return Err(VmmError::StaleHandle);
        }
        self.pin_user_copy_range_inner(idx, start, len, write_required)
    }

    fn pin_user_copy_range_inner(
        &mut self,
        idx: usize,
        start: u64,
        len: usize,
        write_required: bool,
    ) -> Result<UserCopyPin, VmmError> {
        if start == 0 || len == 0 || len > MAX_USER_COPY_LEN {
            return Err(VmmError::UserCopyInvalidRange);
        }
        let end = start
            .checked_add(len as u64)
            .ok_or(VmmError::ArithmeticOverflow)?;
        if start >= super::paging::USER_HALF_END || end > super::paging::USER_HALF_END {
            return Err(VmmError::UserCopyInvalidRange);
        }
        match self.spaces[idx].state {
            AddressSpaceState::Published => {}
            AddressSpaceState::Closing | AddressSpaceState::Quarantined => {
                return Err(VmmError::AddressSpaceClosing);
            }
            _ => return Err(VmmError::NotPublished),
        }

        let first_page = start & !(PAGE_SIZE - 1);
        let last_page = (end - 1) & !(PAGE_SIZE - 1);
        let mut page_count = 0usize;
        let mut pages = [0u64; MAX_USER_COPY_PAGES];
        let mut cur = first_page;
        loop {
            if page_count >= MAX_USER_COPY_PAGES {
                return Err(VmmError::UserCopyInvalidRange);
            }
            pages[page_count] = cur;
            page_count += 1;
            if cur == last_page {
                break;
            }
            cur = cur
                .checked_add(PAGE_SIZE)
                .ok_or(VmmError::ArithmeticOverflow)?;
        }

        let mut indices = [0u16; MAX_USER_COPY_PAGES];
        let mut pinned_count = 0usize;
        for (total_next, &pg) in
            (self.spaces[idx].total_copy_pins..).zip(pages.iter().take(page_count))
        {
            let mut found = None;
            for (m_i, m) in self.spaces[idx]
                .mappings
                .iter()
                .enumerate()
                .take(self.spaces[idx].mapping_len)
            {
                if m.active && pg >= m.vrange.start() && pg < m.vrange.end() {
                    found = Some(m_i);
                    break;
                }
            }
            let Some(m_idx) = found else {
                // Atomic partial-pin rollback.
                for &ri in indices.iter().take(pinned_count) {
                    self.spaces[idx].mappings[ri as usize].copy_pins -= 1;
                    self.spaces[idx].total_copy_pins -= 1;
                }
                return Err(VmmError::UserCopyUnmapped);
            };
            let perms = self.spaces[idx].mappings[m_idx].perms;
            if !perms.user || (write_required && !perms.writable) {
                for &ri in indices.iter().take(pinned_count) {
                    self.spaces[idx].mappings[ri as usize].copy_pins -= 1;
                    self.spaces[idx].total_copy_pins -= 1;
                }
                return Err(VmmError::UserCopyPermissionDenied);
            }
            if total_next >= MAX_USER_COPY_PINS {
                for &ri in indices.iter().take(pinned_count) {
                    self.spaces[idx].mappings[ri as usize].copy_pins -= 1;
                    self.spaces[idx].total_copy_pins -= 1;
                }
                return Err(VmmError::UserCopyPinExhausted);
            }
            let Some(next_m) = self.spaces[idx].mappings[m_idx].copy_pins.checked_add(1) else {
                for &ri in indices.iter().take(pinned_count) {
                    self.spaces[idx].mappings[ri as usize].copy_pins -= 1;
                    self.spaces[idx].total_copy_pins -= 1;
                }
                return Err(VmmError::UserCopyPinExhausted);
            };
            self.spaces[idx].mappings[m_idx].copy_pins = next_m;
            self.spaces[idx].total_copy_pins += 1;
            indices[pinned_count] = m_idx as u16;
            pinned_count += 1;
        }

        Ok(UserCopyPin {
            vmm_id: self.vmm_id,
            slot_idx: idx as u16,
            generation: self.spaces[idx].generation,
            mapping_indices: indices,
            count: pinned_count as u8,
            start,
            len,
        })
    }

    /// Releases a [`UserCopyPin`]. Any identity or accounting failure quarantines
    /// the affected Address Space instead of reclaiming pinned frames (`MEM-007`).
    pub fn unpin_user_copy_range(&mut self, pin: UserCopyPin) -> Result<(), VmmError> {
        if pin.vmm_id != self.vmm_id {
            return Err(VmmError::ForeignHandle);
        }
        let idx = pin.slot_idx as usize;
        if idx >= MAX_ADDRESS_SPACES || self.spaces[idx].generation != pin.generation {
            return Err(VmmError::StaleHandle);
        }
        let mut ok = true;
        for &m_i in pin.mapping_indices.iter().take(pin.count as usize) {
            let mi = m_i as usize;
            if mi >= self.spaces[idx].mapping_len {
                ok = false;
                break;
            }
            match (
                self.spaces[idx].mappings[mi].copy_pins.checked_sub(1),
                self.spaces[idx].total_copy_pins.checked_sub(1),
            ) {
                (Some(nm), Some(nt)) => {
                    self.spaces[idx].mappings[mi].copy_pins = nm;
                    self.spaces[idx].total_copy_pins = nt;
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            self.spaces[idx].state = AddressSpaceState::Quarantined;
            return Err(VmmError::InvalidLifecycleState);
        }
        Ok(())
    }

    /// Destroys an inactive Address Space, resolving mapping pins and verifying
    /// every PMM page-table reclamation result. Preserves unresolved handles in
    /// `Quarantined` rather than reusing the slot.
    /// Destroys a non-active, unpinned Address Space and reclaims/quarantines its frames,
    /// returning the unresolved `AddressSpaceHandle` on failure so callers never drop ownership.
    pub fn destroy_preserving(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        handle: AddressSpaceHandle,
    ) -> Result<(), (VmmError, AddressSpaceHandle)> {
        let idx = match self.validate_handle(&handle) {
            Ok(i) => i,
            Err(e) => return Err((e, handle)),
        };
        if self.active_slot == Some(idx)
            || self.spaces[idx].thread_refs > 0
            || self.spaces[idx].total_copy_pins > 0
        {
            return Err((VmmError::AddressSpaceActive, handle));
        }
        if !matches!(
            self.spaces[idx].state,
            AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
        ) {
            return Err((VmmError::InvalidLifecycleState, handle));
        }
        self.spaces[idx].state = AddressSpaceState::Closing;

        let root_phys = handle.root_phys.start();
        // Resolve any remaining active mappings and their PMM pins first.
        for i in 0..self.spaces[idx].mapping_len {
            let mut m = self.spaces[idx].mappings[i];
            if m.active {
                let pages = m.vrange.page_count();
                for p in 0..pages {
                    if Self::write_existing_leaf_pte(
                        mem,
                        root_phys,
                        m.vrange.start() + p * PAGE_SIZE,
                        PageTableEntry::EMPTY,
                    )
                    .is_err()
                    {
                        self.spaces[idx].state = AddressSpaceState::Quarantined;
                        return Err((VmmError::HardwareAccessFailed, handle));
                    }
                }
                m.active = false;
                self.spaces[idx].mappings[i] = m;
            }
            if m.pin_held {
                if let Err(e) = pmm.unpin_by_identity(
                    m.backing_allocator_id,
                    m.backing_slot_idx,
                    m.backing_generation,
                ) {
                    self.spaces[idx].state = AddressSpaceState::Quarantined;
                    return Err((VmmError::PmmError(e), handle));
                }
                self.spaces[idx].mappings[i].pin_held = false;
            }
        }

        let evidence = ReclamationEvidence::from_trusted_vmm_teardown(true, true, true, true);
        for slot in &mut self.spaces[idx].pt_frames[..self.spaces[idx].pt_len] {
            if let Some(h) = slot.take() {
                match pmm.reclaim_or_quarantine_preserving(h, evidence) {
                    PreservedReclaim::Freed => {}
                    PreservedReclaim::Quarantined(h_back) => {
                        *slot = Some(h_back);
                        self.spaces[idx].state = AddressSpaceState::Quarantined;
                        return Err((VmmError::InvalidLifecycleState, handle));
                    }
                    PreservedReclaim::Failed(e, h_back) => {
                        *slot = Some(h_back);
                        self.spaces[idx].state = AddressSpaceState::Quarantined;
                        return Err((VmmError::PmmError(e), handle));
                    }
                }
            }
        }
        self.spaces[idx].pt_len = 0;
        self.spaces[idx].mapping_len = 0;

        if let Some(root) = self.spaces[idx].root_frame.take() {
            match pmm.reclaim_or_quarantine_preserving(root, evidence) {
                PreservedReclaim::Freed => {}
                PreservedReclaim::Quarantined(root_back) => {
                    self.spaces[idx].root_frame = Some(root_back);
                    self.spaces[idx].state = AddressSpaceState::Quarantined;
                    return Err((VmmError::InvalidLifecycleState, handle));
                }
                PreservedReclaim::Failed(e, root_back) => {
                    self.spaces[idx].root_frame = Some(root_back);
                    self.spaces[idx].state = AddressSpaceState::Quarantined;
                    return Err((VmmError::PmmError(e), handle));
                }
            }
        }

        let slot_gen = self.spaces[idx].generation;
        if let Some(next_gen) = slot_gen.checked_add(1) {
            self.spaces[idx].generation = next_gen;
            self.spaces[idx].state = AddressSpaceState::Empty;
        } else {
            self.spaces[idx].state = AddressSpaceState::Retired;
        }
        Ok(())
    }

    /// Destroys an Address Space without discarding its ownership token on failure.
    ///
    /// The returned handle must be retained whenever the operation returns Err.
    /// The VMM slot also keeps any unresolved page-table/root frame handles quarantined.
    pub fn destroy(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        handle: AddressSpaceHandle,
    ) -> Result<(), (VmmError, AddressSpaceHandle)> {
        self.destroy_preserving(pmm, mem, handle)
    }

    pub fn space_state(&self, handle: &AddressSpaceHandle) -> Result<AddressSpaceState, VmmError> {
        let idx = self.validate_handle(handle)?;
        Ok(self.spaces[idx].state)
    }

    #[cfg(test)]
    pub(crate) fn slot_state_and_unresolved_counts(
        &self,
        slot_idx: u16,
    ) -> (AddressSpaceState, usize, bool) {
        let idx = slot_idx as usize;
        let pt_some = self.spaces[idx]
            .pt_frames
            .iter()
            .filter(|s| s.is_some())
            .count();
        (
            self.spaces[idx].state,
            pt_some,
            self.spaces[idx].root_frame.is_some(),
        )
    }

    #[cfg(test)]
    pub(crate) fn pt_slot_idx(&self, handle: &AddressSpaceHandle, i: usize) -> Option<u16> {
        let idx = handle.slot_idx() as usize;
        self.spaces[idx].pt_frames[i].as_ref().map(|h| h.slot_idx())
    }

    #[cfg(test)]
    pub(crate) fn root_slot_idx(&self, handle: &AddressSpaceHandle) -> Option<u16> {
        let idx = handle.slot_idx() as usize;
        self.spaces[idx].root_frame.as_ref().map(|h| h.slot_idx())
    }

    #[cfg(test)]
    pub(crate) fn unresolved_pin_count(&self, slot_idx: u16) -> usize {
        let idx = slot_idx as usize;
        self.spaces[idx]
            .mappings
            .iter()
            .take(self.spaces[idx].mapping_len)
            .filter(|m| m.pin_held)
            .count()
    }

    pub fn translate_software(
        &self,
        mem: &dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
    ) -> Result<PageTableEntry, VmmError> {
        Self::read_existing_leaf_pte(mem, root_phys, vaddr_u64)
    }

    pub fn stats(&self) -> VmmStats {
        let mut active_space_count = 0usize;
        for s in &self.spaces {
            if matches!(
                s.state,
                AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
            ) {
                active_space_count += 1;
            }
        }
        VmmStats {
            kernel_root_phys: self.kernel_root_phys,
            kernel_pt_frame_count: self.kernel_pt_len
                + usize::from(self.kernel_root_frame.is_some()),
            active_space_count,
            active_slot: self.active_slot,
        }
    }

    fn read_existing_leaf_pte(
        mem: &dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
    ) -> Result<PageTableEntry, VmmError> {
        let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
        // SAFETY: Validated 4-level walk on VMM-owned tables.
        let e4 = unsafe { mem.page_ref(root_phys) }?.entries[vaddr.pml4_index()];
        if !e4.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PDPT frame.
        let e3 = unsafe { mem.page_ref(e4.phys_addr()) }?.entries[vaddr.pdpt_index()];
        if !e3.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PD frame.
        let e2 = unsafe { mem.page_ref(e3.phys_addr()) }?.entries[vaddr.pd_index()];
        if !e2.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PT frame.
        let e1 = unsafe { mem.page_ref(e2.phys_addr()) }?.entries[vaddr.pt_index()];
        if !e1.is_present() {
            return Err(VmmError::NotMapped);
        }
        Ok(e1)
    }

    fn write_leaf_pte_restore(
        mem: &mut dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
        new_leaf: PageTableEntry,
    ) -> Result<(), VmmError> {
        let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
        // SAFETY: Validated 4-level walk on VMM-owned tables.
        let e4 = unsafe { mem.page_ref(root_phys) }?.entries[vaddr.pml4_index()];
        if !e4.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PDPT frame.
        let e3 = unsafe { mem.page_ref(e4.phys_addr()) }?.entries[vaddr.pdpt_index()];
        if !e3.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PD frame.
        let e2 = unsafe { mem.page_ref(e3.phys_addr()) }?.entries[vaddr.pd_index()];
        if !e2.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PT frame.
        let pt = unsafe { mem.page_mut(e2.phys_addr()) }?;
        pt.entries[vaddr.pt_index()] = new_leaf;
        Ok(())
    }

    fn write_existing_leaf_pte(
        mem: &mut dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
        new_leaf: PageTableEntry,
    ) -> Result<(), VmmError> {
        let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
        // SAFETY: Validated 4-level walk on VMM-owned tables.
        let e4 = unsafe { mem.page_ref(root_phys) }?.entries[vaddr.pml4_index()];
        if !e4.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PDPT frame.
        let e3 = unsafe { mem.page_ref(e4.phys_addr()) }?.entries[vaddr.pdpt_index()];
        if !e3.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PD frame.
        let e2 = unsafe { mem.page_ref(e3.phys_addr()) }?.entries[vaddr.pd_index()];
        if !e2.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: Validated PT frame.
        let pt = unsafe { mem.page_mut(e2.phys_addr()) }?;
        if !pt.entries[vaddr.pt_index()].is_present() {
            return Err(VmmError::NotMapped);
        }
        pt.entries[vaddr.pt_index()] = new_leaf;
        Ok(())
    }

    fn validate_handle(&self, handle: &AddressSpaceHandle) -> Result<usize, VmmError> {
        if !self.initialized {
            return Err(VmmError::NotInitialized);
        }
        if handle.vmm_id != self.vmm_id {
            return Err(VmmError::ForeignHandle);
        }
        let idx = handle.slot_idx as usize;
        if idx >= MAX_ADDRESS_SPACES {
            return Err(VmmError::InvalidHandle);
        }
        let slot = &self.spaces[idx];
        if slot.state == AddressSpaceState::Retired {
            return Err(VmmError::SlotRetired);
        }
        if slot.state == AddressSpaceState::Empty || slot.generation != handle.generation {
            return Err(VmmError::StaleHandle);
        }
        Ok(idx)
    }
}

fn alloc_vmm_id(counter: &AtomicU32) -> Result<u32, VmmError> {
    for _ in 0..16 {
        let cur = counter.load(Ordering::Acquire);
        if cur == 0 || cur == u32::MAX {
            return Err(VmmError::AddressSpaceIdExhausted);
        }
        if counter
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(cur);
        }
    }
    Err(VmmError::AddressSpaceIdExhausted)
}

const VMM_UNINIT: u8 = 0;
const VMM_INITING: u8 = 1;
const VMM_READY: u8 = 2;

/// Static single-core Kernel VMM slot (`KERNEL_VMM`),
/// protected by a task-context-only [`TaskLock`] at [`LockRank::VMM`].
pub struct VmmSlot {
    init_state: AtomicU8,
    lock: TaskLock<VmmManager>,
}

impl VmmSlot {
    pub const fn new() -> Self {
        Self {
            init_state: AtomicU8::new(VMM_UNINIT),
            lock: TaskLock::new(LockRank::VMM, VmmManager::uninit()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space(
        &self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
    ) -> Result<VmmStats, VmmError> {
        self.init_kernel_space_with_mmio(mem, tlb, contract, layout, nx_enabled, wp_enabled, &[])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space_with_mmio(
        &self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
        mmio: &[PlatformMmioRegion],
    ) -> Result<VmmStats, VmmError> {
        self.init_kernel_space_with_discovery(
            mem,
            tlb,
            contract,
            layout,
            nx_enabled,
            wp_enabled,
            mmio,
            |_read_phys| {
                (
                    (),
                    [PlatformMmioRegion {
                        virt_base: 0,
                        phys_base: 0,
                        page_count: 0,
                    }; MAX_DISCOVERED_MMIO],
                    0,
                )
            },
        )
        .map(|(stats, ())| stats)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn init_kernel_space_with_discovery<T, F>(
        &self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
        wp_enabled: bool,
        static_mmio: &[PlatformMmioRegion],
        discover: F,
    ) -> Result<(VmmStats, T), VmmError>
    where
        F: FnOnce(
            &mut dyn FnMut(u64, &mut [u8]) -> Result<(), VmmError>,
        ) -> (T, [PlatformMmioRegion; MAX_DISCOVERED_MMIO], usize),
    {
        if self
            .init_state
            .compare_exchange(VMM_UNINIT, VMM_INITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(VmmError::AlreadyInitialized);
        }
        // Acquire `TaskLock` (`LockRank::VMM = 10`) BEFORE `KERNEL_PMM` (`LockRank::PMM = 20`)
        // to preserve strict `VMM -> PMM` lock ranking during initialization.
        let mut vmm_guard = match self.lock.try_lock() {
            Ok(g) => g,
            Err(e) => {
                self.init_state.store(VMM_UNINIT, Ordering::Release);
                return Err(VmmError::SyncViolation(e));
            }
        };
        let res = KERNEL_PMM.with_allocator(|pmm| {
            vmm_guard.init_kernel_space_with_discovery(
                pmm,
                mem,
                tlb,
                contract,
                layout,
                nx_enabled,
                wp_enabled,
                static_mmio,
                discover,
            )
        });
        drop(vmm_guard);
        match res {
            Ok(Ok(out)) => {
                self.init_state.store(VMM_READY, Ordering::Release);
                Ok(out)
            }
            Ok(Err(e)) => {
                self.init_state.store(VMM_UNINIT, Ordering::Release);
                Err(e)
            }
            Err(pmm_err) => {
                self.init_state.store(VMM_UNINIT, Ordering::Release);
                Err(VmmError::PmmError(pmm_err))
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        self.init_state.load(Ordering::Acquire) == VMM_READY
    }

    pub fn with_vmm<R>(&self, f: impl FnOnce(&mut VmmManager) -> R) -> Result<R, VmmError> {
        if self.init_state.load(Ordering::Acquire) != VMM_READY {
            return Err(VmmError::NotInitialized);
        }
        let mut guard = self.lock.try_lock().map_err(|e| match e {
            SyncError::BusyOrRecursive | SyncError::RecursiveLock => VmmError::ReentrantOrBusy,
            other => VmmError::SyncViolation(other),
        })?;
        Ok(f(&mut guard))
    }
}

impl Default for VmmSlot {
    fn default() -> Self {
        Self::new()
    }
}

pub static KERNEL_VMM: VmmSlot = VmmSlot::new();
