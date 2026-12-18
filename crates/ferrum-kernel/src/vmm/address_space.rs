// SPDX-License-Identifier: GPL-2.0-or-later

//! Build-then-publish Address Space lifecycle, 4-level page-table management,
//! CR3/TLB protocol, and VMM->PMM reclamation integration (`WP-05`, `AC-03`).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use crate::boot::{BootContract, MemoryClass, PhysAddrWidth, PhysRange};
use crate::pmm::{
    FrameExtentHandle, KERNEL_PMM, PmmAllocator, ReclaimOutcome, ReclamationEvidence,
};

use super::paging::{
    HardwareTlb, KERNEL_HALF_BASE, MapPermissions, PAGE_SIZE, PageTableEntry, PhysPageAccessor,
    VirtAddr, VirtRange, VmmError,
};

pub const MAX_ADDRESS_SPACES: usize = 16;
pub const MAX_MAPPINGS_PER_SPACE: usize = 64;
pub const MAX_PT_FRAMES_PER_SPACE: usize = 64;
pub const MAX_KERNEL_PT_FRAMES: usize = 256;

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
}

struct AddressSpaceSlot {
    state: AddressSpaceState,
    generation: u32,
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
    /// then switches `CR3` to it. Rolls back all PMM frames if any mapping fails.
    pub fn init_kernel_space(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
    ) -> Result<VmmStats, VmmError> {
        if self.initialized {
            return Err(VmmError::AlreadyInitialized);
        }
        let vmm_id = alloc_vmm_id(&NEXT_VMM_ID)?;
        self.phys_addr_width = contract.phys_addr_width;
        self.nx_enabled = nx_enabled;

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

        // Map Kernel .text (RX), .rodata (R), .data/.bss (RW).
        if let Err(e) = self.map_kernel_segments(pmm, mem, layout) {
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        // Map HHDM RAM / boot / firmware regions with KERNEL_RW (writable + NX).
        if let Err(e) = self.map_hhdm_regions(pmm, mem, contract, layout.hhdm_offset) {
            self.rollback_kernel_init(pmm);
            return Err(e);
        }

        // Publish and activate Kernel-owned CR3.
        self.vmm_id = vmm_id;
        self.initialized = true;
        self.active_slot = None;
        tlb.write_cr3(root_phys);
        if (tlb.read_cr3() & !0xFFF) != root_phys {
            return Err(VmmError::HardwareAccessFailed);
        }
        Ok(self.stats())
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

        let leaf = PageTableEntry::from_leaf(phys, perms, nx, width)?;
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
        unsafe { mem.page_mut(parent_phys) }?.entries[index] = pte;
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

        // Copy Kernel upper-half PML4 entries [256..512] into the new private PML4.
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

    /// Maps a user-half virtual range in `handle` (rejects protected Kernel upper-half).
    #[allow(clippy::too_many_arguments)]
    pub fn map_user_range(
        &mut self,
        pmm: &mut PmmAllocator,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
        phys_start: u64,
        perms: MapPermissions,
    ) -> Result<(), VmmError> {
        if vrange.is_kernel_half() {
            return Err(VmmError::ProtectedKernelRange);
        }
        perms.validate()?;
        if (phys_start & (PAGE_SIZE - 1)) != 0 {
            return Err(VmmError::MisalignedAddress);
        }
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

        let pages = vrange.page_count();
        let total_bytes = pages
            .checked_mul(PAGE_SIZE)
            .ok_or(VmmError::ArithmeticOverflow)?;
        let phys_end = phys_start
            .checked_add(total_bytes)
            .ok_or(VmmError::ArithmeticOverflow)?;
        if phys_end > self.phys_addr_width.exclusive_limit() {
            return Err(VmmError::PhysAddressOutOfRange);
        }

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
                // Roll back any pages already inserted in this failed map call.
                for r in 0..mapped_pages {
                    let _ = Self::clear_leaf_pte(
                        mem,
                        root_phys,
                        vrange.start() + (r as u64) * PAGE_SIZE,
                    );
                }
                return Err(e);
            }
        }

        let m_idx = self.spaces[idx].mapping_len;
        self.spaces[idx].mappings[m_idx] = MappingRecord {
            vrange,
            phys_start,
            perms,
            active: true,
        };
        self.spaces[idx].mapping_len += 1;

        if self.active_slot == Some(idx) {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }
        Ok(())
    }

    /// Changes permissions on an existing user-half mapping (`W^X` enforced).
    /// Executes `invlpg` on every page before returning if the space is active.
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
        new_perms.validate()?;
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

        let root_phys = handle.root_phys.start();
        let pages = vrange.page_count();
        for p in 0..pages {
            let vaddr_u64 = vrange.start() + p * PAGE_SIZE;
            let phys = self.spaces[idx].mappings[rec_idx].phys_start + p * PAGE_SIZE;
            let leaf =
                PageTableEntry::from_leaf(phys, new_perms, self.nx_enabled, self.phys_addr_width)?;
            Self::write_existing_leaf_pte(mem, root_phys, vaddr_u64, leaf)?;
        }
        self.spaces[idx].mappings[rec_idx].perms = new_perms;

        if self.active_slot == Some(idx) {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }
        Ok(())
    }

    /// Unmaps a user-half range and executes `invlpg` if active.
    /// Returns `tlb_invalidated = true` if active TLB entries were invalidated,
    /// `false` if inactive (requiring CR3 flush or quarantine before PMM free).
    pub fn unmap_user_range(
        &mut self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        handle: &AddressSpaceHandle,
        vrange: VirtRange,
    ) -> Result<bool, VmmError> {
        if vrange.is_kernel_half() {
            return Err(VmmError::ProtectedKernelRange);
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

        let root_phys = handle.root_phys.start();
        let pages = vrange.page_count();
        for p in 0..pages {
            Self::clear_leaf_pte(mem, root_phys, vrange.start() + p * PAGE_SIZE)?;
        }
        self.spaces[idx].mappings[rec_idx].active = false;

        let is_active = self.active_slot == Some(idx);
        if is_active {
            for p in 0..pages {
                tlb.invlpg(vrange.start() + p * PAGE_SIZE);
            }
        }
        Ok(is_active)
    }

    /// Submits backing frames for PMM reclamation after VMM unmap (`MEM-007`, `MEM-008`).
    /// Only frames whose TLB invalidation completed (`tlb_invalidated == true`) are freed;
    /// otherwise they are safely quarantined.
    pub fn reclaim_unmapped_backing(
        &self,
        pmm: &mut PmmAllocator,
        backing: FrameExtentHandle,
        tlb_invalidated: bool,
    ) -> Result<ReclaimOutcome, crate::pmm::PmmError> {
        let evidence = if tlb_invalidated {
            // First slice has no untrusted DMA authority; active-space unmap ran invlpg.
            ReclamationEvidence::from_trusted_vmm_teardown(true, true, true, true)
        } else {
            ReclamationEvidence::uncertain()
        };
        pmm.reclaim_or_quarantine(backing, evidence)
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
        // Verify Kernel upper-half PML4 entries [256..512] match Kernel root.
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
                if m.vrange.is_kernel_half() {
                    return Err(VmmError::ProtectedKernelRange);
                }
            }
        }
        self.spaces[idx].state = AddressSpaceState::Published;
        Ok(())
    }

    /// Activates a `Published` Address Space in `CR3` (ordinary CR3 write flushes non-global TLB).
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

    /// Destroys an inactive Address Space and reclaims/quarantines its page-table frames.
    pub fn destroy(
        &mut self,
        pmm: &mut PmmAllocator,
        handle: AddressSpaceHandle,
    ) -> Result<(), VmmError> {
        let idx = self.validate_handle(&handle)?;
        if self.active_slot == Some(idx) {
            return Err(VmmError::AddressSpaceActive);
        }
        if !matches!(
            self.spaces[idx].state,
            AddressSpaceState::PrivateBuilding | AddressSpaceState::Published
        ) {
            return Err(VmmError::InvalidLifecycleState);
        }
        self.spaces[idx].state = AddressSpaceState::Closing;

        let evidence = ReclamationEvidence::from_trusted_vmm_teardown(true, true, true, true);
        for slot in &mut self.spaces[idx].pt_frames[..self.spaces[idx].pt_len] {
            if let Some(h) = slot.take() {
                let _ = pmm.reclaim_or_quarantine(h, evidence);
            }
        }
        self.spaces[idx].pt_len = 0;
        self.spaces[idx].mapping_len = 0;
        if let Some(root) = self.spaces[idx].root_frame.take() {
            let _ = pmm.reclaim_or_quarantine(root, evidence);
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

    pub fn space_state(&self, handle: &AddressSpaceHandle) -> Result<AddressSpaceState, VmmError> {
        let idx = self.validate_handle(handle)?;
        Ok(self.spaces[idx].state)
    }

    /// Software page-table lookup for diagnostics/testing.
    pub fn translate_software(
        &self,
        mem: &dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
    ) -> Result<PageTableEntry, VmmError> {
        let vaddr = VirtAddr::new_aligned(vaddr_u64)?;
        // SAFETY: `root_phys` is a valid VMM-owned PML4.
        let pml4 = unsafe { mem.page_ref(root_phys) }?;
        let e4 = pml4.entries[vaddr.pml4_index()];
        if !e4.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: `e4.phys_addr()` is a valid PDPT frame.
        let pdpt = unsafe { mem.page_ref(e4.phys_addr()) }?;
        let e3 = pdpt.entries[vaddr.pdpt_index()];
        if !e3.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: `e3.phys_addr()` is a valid PD frame.
        let pd = unsafe { mem.page_ref(e3.phys_addr()) }?;
        let e2 = pd.entries[vaddr.pd_index()];
        if !e2.is_present() {
            return Err(VmmError::NotMapped);
        }
        // SAFETY: `e2.phys_addr()` is a valid PT frame.
        let pt = unsafe { mem.page_ref(e2.phys_addr()) }?;
        let e1 = pt.entries[vaddr.pt_index()];
        if !e1.is_present() {
            return Err(VmmError::NotMapped);
        }
        Ok(e1)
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

    fn clear_leaf_pte(
        mem: &mut dyn PhysPageAccessor,
        root_phys: u64,
        vaddr_u64: u64,
    ) -> Result<(), VmmError> {
        Self::write_existing_leaf_pte(mem, root_phys, vaddr_u64, PageTableEntry::EMPTY)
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
const VMM_BUSY: u8 = 3;

struct VmmAccessGuard<'a> {
    state: &'a AtomicU8,
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    was_if: bool,
}

impl Drop for VmmAccessGuard<'_> {
    fn drop(&mut self) {
        self.state.store(VMM_READY, Ordering::Release);
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        crate::irq::restore_interrupts(self.was_if);
    }
}

/// Static single-core Kernel VMM slot (`KERNEL_VMM`) enforcing non-reentrant access.
pub struct VmmSlot {
    state: AtomicU8,
    inner: UnsafeCell<VmmManager>,
}

// SAFETY: Exclusive mutable access to `inner` is enforced at runtime by atomic
// `VMM_READY -> VMM_BUSY -> VMM_READY` CAS transitions (rejecting reentrant or
// concurrent calls with `Err(VmmError::ReentrantOrBusy)`), plus local IRQ disable
// on freestanding x86_64 (hard IRQs and NMIs never access VMM).
unsafe impl Sync for VmmSlot {}

impl VmmSlot {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(VMM_UNINIT),
            inner: UnsafeCell::new(VmmManager::uninit()),
        }
    }

    pub fn init_kernel_space(
        &self,
        mem: &mut dyn PhysPageAccessor,
        tlb: &dyn HardwareTlb,
        contract: &BootContract,
        layout: KernelLayoutInfo,
        nx_enabled: bool,
    ) -> Result<VmmStats, VmmError> {
        if self
            .state
            .compare_exchange(VMM_UNINIT, VMM_INITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(VmmError::AlreadyInitialized);
        }
        let res = KERNEL_PMM.with_allocator(|pmm| {
            // SAFETY: `VMM_INITING` grants exclusive initialization access.
            unsafe {
                (*self.inner.get()).init_kernel_space(pmm, mem, tlb, contract, layout, nx_enabled)
            }
        });
        match res {
            Ok(Ok(stats)) => {
                self.state.store(VMM_READY, Ordering::Release);
                Ok(stats)
            }
            Ok(Err(e)) => {
                self.state.store(VMM_UNINIT, Ordering::Release);
                Err(e)
            }
            Err(pmm_err) => {
                self.state.store(VMM_UNINIT, Ordering::Release);
                Err(VmmError::PmmError(pmm_err))
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        let s = self.state.load(Ordering::Acquire);
        s == VMM_READY || s == VMM_BUSY
    }

    pub fn with_vmm<R>(&self, f: impl FnOnce(&mut VmmManager) -> R) -> Result<R, VmmError> {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let was_if = crate::irq::save_and_disable_interrupts();

        match self
            .state
            .compare_exchange(VMM_READY, VMM_BUSY, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                let _guard = VmmAccessGuard {
                    state: &self.state,
                    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                    was_if,
                };
                // SAFETY: `VMM_READY -> VMM_BUSY` succeeded exclusively; `_guard` restores state & IF.
                Ok(f(unsafe { &mut *self.inner.get() }))
            }
            Err(VMM_BUSY) => {
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                crate::irq::restore_interrupts(was_if);
                Err(VmmError::ReentrantOrBusy)
            }
            Err(_) => {
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                crate::irq::restore_interrupts(was_if);
                Err(VmmError::NotInitialized)
            }
        }
    }
}

impl Default for VmmSlot {
    fn default() -> Self {
        Self::new()
    }
}

pub static KERNEL_VMM: VmmSlot = VmmSlot::new();
