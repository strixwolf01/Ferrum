// SPDX-License-Identifier: GPL-2.0-or-later

//! Host unit and property tests for WP-05 VMM, Page Tables, CR3/TLB, and `#PF` (`AC-03`).

extern crate std;
use core::cell::RefCell;
use std::boxed::Box;
use std::collections::BTreeMap;
use std::vec::Vec;

use crate::boot::{
    BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
    PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
};
use crate::pmm::{PmmAllocator, ReclaimOutcome};
use crate::vmm::{
    AddressSpaceState, HardwareTlb, KERNEL_HALF_BASE, KernelLayoutInfo, MAX_ADDRESS_SPACES,
    MAX_MAPPINGS_PER_SPACE, MapPermissions, PAGE_SIZE, PTE_GLOBAL, PTE_HUGE_PAGE, PTE_NO_EXECUTE,
    PTE_PRESENT, PageFaultClass, PageTable, PageTableEntry, PhysPageAccessor, VirtAddr, VirtRange,
    VmmError, VmmManager, classify_page_fault,
};

struct MockPhysMem {
    pages: BTreeMap<u64, Box<PageTable>>,
}

impl MockPhysMem {
    fn new() -> Self {
        Self {
            pages: BTreeMap::new(),
        }
    }

    fn ensure_zeroed(&mut self, phys: u64) {
        self.pages.entry(phys).or_insert_with(|| {
            Box::new(PageTable {
                entries: [PageTableEntry::EMPTY; 512],
            })
        });
    }
}

impl PhysPageAccessor for MockPhysMem {
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
        self.pages
            .get(&phys_addr)
            .map(|b| b.as_ref())
            .ok_or(VmmError::HardwareAccessFailed)
    }

    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
        self.ensure_zeroed(phys_addr);
        self.pages
            .get_mut(&phys_addr)
            .map(|b| b.as_mut())
            .ok_or(VmmError::HardwareAccessFailed)
    }
}

struct MockTlb {
    cr3: RefCell<u64>,
    cr3_writes: RefCell<Vec<u64>>,
    invlpgs: RefCell<Vec<u64>>,
}

impl MockTlb {
    fn new() -> Self {
        Self {
            cr3: RefCell::new(0),
            cr3_writes: RefCell::new(Vec::new()),
            invlpgs: RefCell::new(Vec::new()),
        }
    }
}

impl HardwareTlb for MockTlb {
    fn read_cr3(&self) -> u64 {
        *self.cr3.borrow()
    }

    fn write_cr3(&self, phys_root: u64) {
        *self.cr3.borrow_mut() = phys_root;
        self.cr3_writes.borrow_mut().push(phys_root);
    }

    fn invlpg(&self, vaddr: u64) {
        self.invlpgs.borrow_mut().push(vaddr);
    }
}

fn setup_kernel_vmm() -> (Box<PmmAllocator>, Box<VmmManager>, MockPhysMem, MockTlb) {
    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: valid uninit BootContract pointer.
    unsafe {
        BootContract::init_empty_at(uninit.as_mut_ptr());
    }
    // SAFETY: all fields initialized.
    let mut contract = unsafe { uninit.assume_init() };
    contract.phys_addr_width = w;
    contract.hhdm_offset = Some(0xFFFF_8000_0000_0000);
    contract.bootloader = BootloaderInfo {
        name: BoundedBytes::try_from_slice(b"test-boot", CapacityKind::BootloaderName).unwrap(),
        version: BoundedBytes::try_from_slice(b"1.0", CapacityKind::BootloaderVersion).unwrap(),
        protocol_revision: 3,
    };
    contract.kernel_image = KernelImageInfo {
        phys_range: PhysRange::from_base_len(0x200_000, 0x10_000, w).unwrap(),
        virtual_base: 0xFFFF_FFFF_8000_0000,
    };
    let raw = [RawMemoryRegion {
        range: PhysRange::from_base_len(0x400_000, 128 * PAGE_SIZE, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;

    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut vmm = Box::new(VmmManager::uninit());
    let mut mem = MockPhysMem::new();
    let tlb = MockTlb::new();

    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    };
    vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true)
        .unwrap();
    (pmm, vmm, mem, tlb)
}

#[test]
fn vmm_canonical_wx_and_pte_validation() {
    let w = PhysAddrWidth::new(36).unwrap();
    assert_eq!(
        VirtAddr::new_aligned(0x0000_8000_0000_0000),
        Err(VmmError::NonCanonicalAddress)
    );
    assert_eq!(
        VirtAddr::new_aligned(0x0000_1001),
        Err(VmmError::MisalignedAddress)
    );
    assert_eq!(
        VirtRange::from_base_pages(0x0000_7FFF_FFFF_F000, 2),
        Err(VmmError::KernelUserOverlap)
    );

    let wx = MapPermissions {
        writable: true,
        executable: true,
        user: false,
    };
    assert_eq!(
        PageTableEntry::from_leaf(0x1000, wx, true, w),
        Err(VmmError::WxViolation)
    );

    // Reserved bit and huge-page rejection.
    assert_eq!(
        PageTableEntry::validate_raw(PTE_PRESENT | PTE_HUGE_PAGE | 0x1000, w, true),
        Err(VmmError::UnsupportedPageSize)
    );
    assert_eq!(
        PageTableEntry::validate_raw(PTE_PRESENT | (1u64 << 40) | 0x1000, w, true),
        Err(VmmError::PhysAddressOutOfRange)
    );
    assert_eq!(
        PageTableEntry::validate_raw(PTE_PRESENT | PTE_NO_EXECUTE | 0x1000, w, false),
        Err(VmmError::NxNotSupported)
    );
}

#[test]
fn vmm_kernel_permissions_hhdm_nx_and_immutable_upper_half() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let root = vmm.stats().kernel_root_phys;

    // Text is RX, rodata is R+NX, data is RW+NX, HHDM is RW+NX, none global.
    let e_text = vmm
        .translate_software(&mem, root, 0xFFFF_FFFF_8000_0000)
        .unwrap();
    assert!(!e_text.is_writable() && !e_text.is_no_execute());
    let e_ro = vmm
        .translate_software(&mem, root, 0xFFFF_FFFF_8000_2000)
        .unwrap();
    assert!(!e_ro.is_writable() && e_ro.is_no_execute());
    let e_data = vmm
        .translate_software(&mem, root, 0xFFFF_FFFF_8000_4000)
        .unwrap();
    assert!(e_data.is_writable() && e_data.is_no_execute());
    let e_hhdm = vmm
        .translate_software(&mem, root, 0xFFFF_8000_0040_0000)
        .unwrap();
    assert!(e_hhdm.is_writable() && e_hhdm.is_no_execute());
    assert_eq!(e_hhdm.raw() & PTE_GLOBAL, 0);

    // Upper-half mutations are rejected (MEM-003, TLB-004).
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let k_range = VirtRange::from_base_pages(KERNEL_HALF_BASE, 1).unwrap();
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            k_range,
            0x400_000,
            MapPermissions::KERNEL_RW
        ),
        Err(VmmError::ProtectedKernelRange)
    );
    assert_eq!(
        vmm.unmap_user_range(&mut mem, &tlb, &as_h, k_range),
        Err(VmmError::ProtectedKernelRange)
    );
    assert_eq!(
        vmm.protect_user_range(&mut mem, &tlb, &as_h, k_range, MapPermissions::KERNEL_R),
        Err(VmmError::ProtectedKernelRange)
    );
    vmm.destroy(&mut pmm, as_h).unwrap();
}

#[test]
fn vmm_build_publish_cr3_invlpg_protect_and_reclamation() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    assert_eq!(
        vmm.space_state(&as_h),
        Ok(AddressSpaceState::PrivateBuilding)
    );

    // Unpublished Address Space cannot be activated (MEM-002).
    assert_eq!(vmm.activate(&tlb, &as_h), Err(VmmError::NotPublished));

    let backing = pmm.allocate_frames(2, 1).unwrap();
    let backing_phys = backing.start_phys();
    let urange = VirtRange::from_base_pages(0x0040_0000, 2).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        urange,
        backing_phys,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Published));

    // Activate: CR3 switches to secondary root.
    vmm.activate(&tlb, &as_h).unwrap();
    assert_eq!(tlb.read_cr3(), as_h.root_phys().start());

    // Active Address Space cannot be destroyed while active.
    // Downgrade RW -> RO executes invlpg on both pages.
    tlb.invlpgs.borrow_mut().clear();
    vmm.protect_user_range(&mut mem, &tlb, &as_h, urange, MapPermissions::USER_R)
        .unwrap();
    assert_eq!(*tlb.invlpgs.borrow(), std::vec![0x0040_0000, 0x0040_1000]);

    // Active unmap executes invlpg and enables safe PMM reclamation.
    tlb.invlpgs.borrow_mut().clear();
    let tlb_inv = vmm.unmap_user_range(&mut mem, &tlb, &as_h, urange).unwrap();
    assert!(tlb_inv);
    assert_eq!(*tlb.invlpgs.borrow(), std::vec![0x0040_0000, 0x0040_1000]);
    assert_eq!(
        vmm.reclaim_unmapped_backing(&mut pmm, backing, tlb_inv),
        Ok(ReclaimOutcome::Freed)
    );

    // Uncertain (inactive unmap without CR3 flush) quarantines backing frames (MEM-008).
    let b2 = pmm.allocate_frames(1, 1).unwrap();
    let b2_phys = b2.start_phys();
    let u2 = VirtRange::from_base_pages(0x0050_0000, 1).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        u2,
        b2_phys,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.deactivate_to_kernel(&tlb).unwrap();
    assert_eq!(tlb.read_cr3(), vmm.stats().kernel_root_phys);

    let inv2 = vmm.unmap_user_range(&mut mem, &tlb, &as_h, u2).unwrap();
    assert!(!inv2);
    assert_eq!(
        vmm.reclaim_unmapped_backing(&mut pmm, b2, inv2),
        Ok(ReclaimOutcome::Quarantined)
    );

    // Destroy inactive space and verify stale handle rejection.
    let gen_before = as_h.generation();
    let slot_before = as_h.slot_idx();
    vmm.destroy(&mut pmm, as_h).unwrap();
    let as_new = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    assert_eq!(as_new.slot_idx(), slot_before);
    assert_eq!(as_new.generation(), gen_before + 1);
    vmm.destroy(&mut pmm, as_new).unwrap();
}

#[test]
fn vmm_capacity_exhaustion_and_page_fault_classification() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let mut spaces = Vec::new();
    for _ in 0..MAX_ADDRESS_SPACES {
        spaces.push(vmm.create_address_space(&mut pmm, &mut mem).unwrap());
    }
    assert_eq!(
        vmm.create_address_space(&mut pmm, &mut mem),
        Err(VmmError::AddressSpaceCapacityExhausted)
    );
    let first = spaces.swap_remove(0);
    // Test mapping capacity exhaustion.
    for i in 0..MAX_MAPPINGS_PER_SPACE {
        let vr = VirtRange::from_base_pages(0x0010_0000 + (i as u64) * PAGE_SIZE, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &first,
            vr,
            0x400_000,
            MapPermissions::USER_R,
        )
        .unwrap();
    }
    let extra = VirtRange::from_base_pages(0x0020_0000, 1).unwrap();
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &first,
            extra,
            0x400_000,
            MapPermissions::USER_R
        ),
        Err(VmmError::MappingCapacityExhausted)
    );
    vmm.destroy(&mut pmm, first).unwrap();
    for s in spaces {
        vmm.destroy(&mut pmm, s).unwrap();
    }

    assert_eq!(
        classify_page_fault(0x0, 0x1000).class,
        PageFaultClass::NotPresent
    );
    assert_eq!(
        classify_page_fault(0x3, 0x1000).class,
        PageFaultClass::ProtectionViolation
    );
    assert_eq!(
        classify_page_fault(0x8, 0x1000).class,
        PageFaultClass::ReservedBitViolation
    );
    assert_eq!(
        classify_page_fault(0x0, 0x0000_8000_0000_0000).class,
        PageFaultClass::NonCanonicalAccess
    );
    assert_eq!(
        classify_page_fault(0x4, 0x1000).class,
        PageFaultClass::UnsupportedUserMapping
    );
}
