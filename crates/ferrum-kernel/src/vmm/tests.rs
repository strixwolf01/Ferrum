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
use crate::pmm::{PmmAllocator, PmmError, ReclaimOutcome, ReclamationEvidence};
use crate::vmm::{
    AddressSpaceState, HardwareTlb, KERNEL_HALF_BASE, KERNEL_MMIO_LAPIC_VA, KernelLayoutInfo,
    MAX_ADDRESS_SPACES, MAX_MAPPINGS_PER_SPACE, MapPermissions, PAGE_SIZE, PTE_CACHE_DISABLE,
    PTE_GLOBAL, PTE_HUGE_PAGE, PTE_NO_EXECUTE, PTE_PRESENT, PTE_USER, PTE_WRITE_THROUGH,
    PageFaultClass, PageTable, PageTableEntry, PhysPageAccessor, PlatformMmioRegion, VirtAddr,
    VirtRange, VmmError, VmmManager, classify_page_fault,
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

/// Fault-injecting PhysPageAccessor that fails on the `fail_on_mut_call`-th `page_mut` call.
struct FailingPhysMem<'a> {
    inner: &'a mut MockPhysMem,
    mut_calls: usize,
    fail_on_mut_call: usize,
    fail_rollback: bool,
}

impl<'a> FailingPhysMem<'a> {
    fn new(inner: &'a mut MockPhysMem, fail_on_mut_call: usize, fail_rollback: bool) -> Self {
        Self {
            inner,
            mut_calls: 0,
            fail_on_mut_call,
            fail_rollback,
        }
    }
}

impl PhysPageAccessor for FailingPhysMem<'_> {
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
        // SAFETY: Delegates to `MockPhysMem`.
        unsafe { self.inner.page_ref(phys_addr) }
    }

    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
        self.mut_calls += 1;
        if self.mut_calls == self.fail_on_mut_call
            || (self.fail_rollback && self.mut_calls > self.fail_on_mut_call)
        {
            return Err(VmmError::HardwareAccessFailed);
        }
        // SAFETY: Delegates to `MockPhysMem`.
        unsafe { self.inner.page_mut(phys_addr) }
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

fn make_contract() -> Box<BootContract> {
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
    contract
}

fn default_layout() -> KernelLayoutInfo {
    KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    }
}

fn setup_kernel_vmm() -> (Box<PmmAllocator>, Box<VmmManager>, MockPhysMem, MockTlb) {
    let contract = make_contract();
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut vmm = Box::new(VmmManager::uninit());
    let mut mem = MockPhysMem::new();
    let tlb = MockTlb::new();
    vmm.init_kernel_space(
        &mut pmm,
        &mut mem,
        &tlb,
        &contract,
        default_layout(),
        true,
        true,
    )
    .unwrap();
    (pmm, vmm, mem, tlb)
}

#[test]
fn vmm_canonical_wx_nx_required_and_pte_validation() {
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
        user: true,
    };
    assert_eq!(
        PageTableEntry::from_leaf(0x1000, wx, true, w),
        Err(VmmError::WxViolation)
    );

    // VMM initialization MUST fail closed when NX is not enabled!
    let contract = make_contract();
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let free_before = pmm.stats().free_frames;
    let mut vmm = Box::new(VmmManager::uninit());
    let mut mem = MockPhysMem::new();
    let tlb = MockTlb::new();
    assert_eq!(
        vmm.init_kernel_space(
            &mut pmm,
            &mut mem,
            &tlb,
            &contract,
            default_layout(),
            false,
            true
        ),
        Err(VmmError::NxNotSupported)
    );
    assert_eq!(
        vmm.init_kernel_space(
            &mut pmm,
            &mut mem,
            &tlb,
            &contract,
            default_layout(),
            true,
            false
        ),
        Err(VmmError::WriteProtectNotSupported)
    );
    assert_eq!(pmm.stats().free_frames, free_before);
    assert!(tlb.cr3_writes.borrow().is_empty());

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

    let backing = pmm.allocate_frames(1, 1).unwrap();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let k_range = VirtRange::from_base_pages(KERNEL_HALF_BASE, 1).unwrap();
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            k_range,
            &backing,
            0,
            MapPermissions::USER_RW
        ),
        Err(VmmError::ProtectedKernelRange)
    );
    // Reject supervisor-only permission in user space.
    let u_range = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            u_range,
            &backing,
            0,
            MapPermissions::KERNEL_RW
        ),
        Err(VmmError::SupervisorPermissionInUserSpace)
    );
    assert_eq!(
        vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, k_range),
        Err(VmmError::ProtectedKernelRange)
    );
    assert_eq!(
        vmm.protect_user_range(&mut mem, &tlb, &as_h, k_range, MapPermissions::USER_R),
        Err(VmmError::ProtectedKernelRange)
    );
    pmm.rollback_unpublished(backing).unwrap();
    vmm.destroy(&mut pmm, &mut mem, as_h).unwrap();
}

#[test]
fn vmm_backing_pins_reject_premature_reclaim_foreign_stale_and_unrelated_proof() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let mut foreign_pmm = Box::new(PmmAllocator::uninit());
    foreign_pmm
        .init_from_boot_contract(&make_contract())
        .unwrap();

    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b1 = pmm.allocate_frames(2, 1).unwrap();
    let b_unrelated = pmm.allocate_frames(1, 1).unwrap();
    let b_foreign = foreign_pmm.allocate_frames(1, 1).unwrap();

    let u1 = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();
    let u2 = VirtRange::from_base_pages(0x0040_1000, 1).unwrap();

    // Foreign backing rejected.
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            u1,
            &b_foreign,
            0,
            MapPermissions::USER_RW
        ),
        Err(VmmError::PmmError(PmmError::ForeignAllocator))
    );
    // Out-of-bounds offset rejected.
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            u1,
            &b1,
            2,
            MapPermissions::USER_RW
        ),
        Err(VmmError::InvalidRange)
    );

    // Map two independent virtual pages to frame 0 and frame 1 of `b1`.
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        u1,
        &b1,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        u2,
        &b1,
        1,
        MapPermissions::USER_RW,
    )
    .unwrap();

    // Overlapping mapping rejected without corrupting existing pin.
    assert_eq!(
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            u1,
            &b_unrelated,
            0,
            MapPermissions::USER_RW
        ),
        Err(VmmError::AlreadyMapped)
    );

    vmm.publish(&mem, &as_h).unwrap();
    vmm.activate(&tlb, &as_h).unwrap();

    // Caller cannot reclaim unrelated backing frame via `unmap_and_reclaim_backing`.
    assert_eq!(
        vmm.unmap_and_reclaim_backing(&mut pmm, &mut mem, &tlb, &as_h, u1, b_unrelated),
        Err(VmmError::InvalidHandle)
    );

    // Cannot rollback while pinned by active mappings.
    assert_eq!(pmm.pin_count(&b1), Ok(2));

    // Unmapping u1 releases 1 pin; 1 pin remains -> `b1` still pinned!
    let inv1 = vmm
        .unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, u1)
        .unwrap();
    assert!(inv1);
    assert_eq!(pmm.pin_count(&b1), Ok(1));

    // Unmapping & reclaiming u2 releases last pin and frees `b1` safely!
    assert_eq!(
        vmm.unmap_and_reclaim_backing(&mut pmm, &mut mem, &tlb, &as_h, u2, b1),
        Ok(ReclaimOutcome::Freed)
    );

    vmm.deactivate_to_kernel(&tlb).unwrap();
    vmm.destroy(&mut pmm, &mut mem, as_h).unwrap();
    foreign_pmm.rollback_unpublished(b_foreign).unwrap();
}

#[test]
fn vmm_multipage_protect_and_unmap_failure_injection_and_rollback() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b = pmm.allocate_frames(3, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 3).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &b,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    vmm.activate(&tlb, &as_h).unwrap();

    // Inject failure on 2nd page write of 3-page `protect_user_range` (call #2: page 0 succeeds, page 1 fails).
    {
        let mut fmem = FailingPhysMem::new(&mut mem, 2, false);
        assert_eq!(
            vmm.protect_user_range(&mut fmem, &tlb, &as_h, ur, MapPermissions::USER_R),
            Err(VmmError::HardwareAccessFailed)
        );
    }
    // Page 0 must be rolled back to USER_RW, space remains Published!
    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Published));
    assert!(
        vmm.translate_software(&mem, as_h.root_phys().start(), 0x0040_0000)
            .unwrap()
            .is_writable()
    );

    // Inject failure on 2nd page write of 3-page `unmap_user_range` -> rolled back, pin preserved!
    {
        let mut fmem = FailingPhysMem::new(&mut mem, 2, false);
        assert_eq!(
            vmm.unmap_user_range(&mut pmm, &mut fmem, &tlb, &as_h, ur),
            Err(VmmError::HardwareAccessFailed)
        );
    }
    assert_eq!(pmm.pin_count(&b), Ok(1));
    assert!(
        vmm.translate_software(&mem, as_h.root_phys().start(), 0x0040_0000)
            .unwrap()
            .is_present()
    );

    // Inject failure during BOTH forward pass AND rollback -> Space transitions to Quarantined!
    {
        let mut fmem = FailingPhysMem::new(&mut mem, 2, true);
        assert_eq!(
            vmm.protect_user_range(&mut fmem, &tlb, &as_h, ur, MapPermissions::USER_R),
            Err(VmmError::HardwareAccessFailed)
        );
    }
    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Quarantined));
    // Quarantined space rejects further operations, and backing `b` stays pinned!
    assert_eq!(pmm.pin_count(&b), Ok(1));
    assert_eq!(
        vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, ur),
        Err(VmmError::InvalidLifecycleState)
    );
    let _ = b;
}

#[test]
fn vmm_destroy_preserves_ownership_and_quarantines_on_pmm_failure() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b = pmm.allocate_frames(1, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &b,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    vmm.activate(&tlb, &as_h).unwrap();

    // Active Address Space cannot be destroyed; the exact ownership token returns.
    let (destroy_error, active_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
    assert_eq!(destroy_error, VmmError::AddressSpaceActive);
    assert_eq!(
        vmm.space_state(&active_handle),
        Ok(AddressSpaceState::Published)
    );

    // Quarantine the backing extent. After deactivation, destroy must return the same
    // AddressSpace identity and leave the slot quarantined rather than marking it Empty.
    let _ = pmm.reclaim_or_quarantine(b, ReclamationEvidence::uncertain());
    vmm.deactivate_to_kernel(&tlb).unwrap();
    let (destroy_error, quarantined_handle) =
        vmm.destroy(&mut pmm, &mut mem, active_handle).unwrap_err();
    assert_eq!(
        destroy_error,
        VmmError::PmmError(PmmError::ExtentQuarantined)
    );
    assert_eq!(
        vmm.space_state(&quarantined_handle),
        Ok(AddressSpaceState::Quarantined)
    );
    let _quarantined_handle = quarantined_handle;
}

#[test]
fn vmm_capacity_exhaustion_and_page_fault_classification() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let b = pmm.allocate_frames(1, 1).unwrap();
    let mut spaces = Vec::new();
    for _ in 0..MAX_ADDRESS_SPACES {
        spaces.push(vmm.create_address_space(&mut pmm, &mut mem).unwrap());
    }
    assert_eq!(
        vmm.create_address_space(&mut pmm, &mut mem),
        Err(VmmError::AddressSpaceCapacityExhausted)
    );
    let first = spaces.swap_remove(0);
    for i in 0..MAX_MAPPINGS_PER_SPACE {
        let vr = VirtRange::from_base_pages(0x0010_0000 + (i as u64) * PAGE_SIZE, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &first,
            vr,
            &b,
            0,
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
            &b,
            0,
            MapPermissions::USER_R
        ),
        Err(VmmError::MappingCapacityExhausted)
    );
    vmm.destroy(&mut pmm, &mut mem, first).unwrap();
    for s in spaces {
        vmm.destroy(&mut pmm, &mut mem, s).unwrap();
    }
    pmm.rollback_unpublished(b).unwrap();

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

#[test]
fn vmm_map_user_range_per_page_failure_and_rollback_quarantine() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b = pmm.allocate_frames(3, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 3).unwrap();

    // Pre-allocate intermediate page-table frames so `map_user_range` issues 1 `page_mut` per leaf PTE.
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &b,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, ur)
        .unwrap();
    assert_eq!(pmm.pin_count(&b), Ok(0));

    // Forward failure at every page index (0, 1, 2) with successful rollback.
    for fail_call in 1..=3 {
        let mut fmem = FailingPhysMem::new(&mut mem, fail_call, false);
        assert_eq!(
            vmm.map_user_range(
                &mut pmm,
                &mut fmem,
                &tlb,
                &as_h,
                ur,
                &b,
                0,
                MapPermissions::USER_RW,
            ),
            Err(VmmError::HardwareAccessFailed)
        );
        assert_eq!(
            vmm.space_state(&as_h),
            Ok(AddressSpaceState::PrivateBuilding)
        );
        assert_eq!(pmm.pin_count(&b), Ok(0));
        for page in 0..3 {
            assert_eq!(
                vmm.translate_software(&mem, as_h.root_phys().start(), 0x0040_0000 + page * 0x1000),
                Err(VmmError::NotMapped)
            );
        }
    }

    // Rollback failure after installing page 0: space MUST be Quarantined and pin MUST be retained!
    {
        let mut fmem = FailingPhysMem::new(&mut mem, 2, true);
        assert_eq!(
            vmm.map_user_range(
                &mut pmm,
                &mut fmem,
                &tlb,
                &as_h,
                ur,
                &b,
                0,
                MapPermissions::USER_RW,
            ),
            Err(VmmError::HardwareAccessFailed)
        );
    }
    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Quarantined));
    assert_eq!(pmm.pin_count(&b), Ok(1));
    assert_eq!(pmm.rollback_unpublished(b), Err(PmmError::ExtentPinned));
    assert_eq!(
        vmm.publish(&mem, &as_h),
        Err(VmmError::InvalidLifecycleState)
    );
}

#[test]
fn vmm_protect_and_unmap_per_page_and_rollback_failures() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b = pmm.allocate_frames(3, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 3).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &b,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    vmm.activate(&tlb, &as_h).unwrap();

    // Active protect & unmap failure at every page index (0, 1, 2).
    for fail_call in 1..=3 {
        tlb.invlpgs.borrow_mut().clear();
        {
            let mut fmem = FailingPhysMem::new(&mut mem, fail_call, false);
            assert_eq!(
                vmm.protect_user_range(&mut fmem, &tlb, &as_h, ur, MapPermissions::USER_R),
                Err(VmmError::HardwareAccessFailed)
            );
        }
        assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Published));
        for page in 0..3 {
            let pte = vmm
                .translate_software(&mem, as_h.root_phys().start(), 0x0040_0000 + page * 0x1000)
                .unwrap();
            assert!(pte.is_present() && pte.is_writable());
        }
        if fail_call > 1 {
            assert!(!tlb.invlpgs.borrow().is_empty());
        }

        {
            let mut fmem = FailingPhysMem::new(&mut mem, fail_call, false);
            assert_eq!(
                vmm.unmap_user_range(&mut pmm, &mut fmem, &tlb, &as_h, ur),
                Err(VmmError::HardwareAccessFailed)
            );
        }
        assert_eq!(pmm.pin_count(&b), Ok(1));
        for page in 0..3 {
            assert!(
                vmm.translate_software(&mem, as_h.root_phys().start(), 0x0040_0000 + page * 0x1000)
                    .unwrap()
                    .is_present()
            );
        }
    }

    // Inactive unmap failure at every page index (0, 1, 2).
    vmm.deactivate_to_kernel(&tlb).unwrap();
    for fail_call in 1..=3 {
        let mut fmem = FailingPhysMem::new(&mut mem, fail_call, false);
        assert_eq!(
            vmm.unmap_user_range(&mut pmm, &mut fmem, &tlb, &as_h, ur),
            Err(VmmError::HardwareAccessFailed)
        );
        assert_eq!(pmm.pin_count(&b), Ok(1));
    }

    // Unmap rollback failure -> Quarantined and pin retained!
    {
        let mut fmem = FailingPhysMem::new(&mut mem, 2, true);
        assert_eq!(
            vmm.unmap_user_range(&mut pmm, &mut fmem, &tlb, &as_h, ur),
            Err(VmmError::HardwareAccessFailed)
        );
    }
    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Quarantined));
    assert_eq!(pmm.pin_count(&b), Ok(1));
    let _ = b;
}

fn assert_quarantined_slot_unreusable(
    vmm: &mut VmmManager,
    pmm: &mut PmmAllocator,
    mem: &mut MockPhysMem,
) {
    let mut extras = Vec::new();
    for _ in 1..MAX_ADDRESS_SPACES {
        extras.push(vmm.create_address_space(pmm, mem).unwrap());
    }
    assert_eq!(
        vmm.create_address_space(pmm, mem),
        Err(VmmError::AddressSpaceCapacityExhausted)
    );
    for e in extras {
        vmm.destroy(pmm, mem, e).unwrap();
    }
}

#[test]
fn vmm_destroy_preserves_unresolved_pt_and_root_handles() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let ur = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();

    // Case 1: PT-frame reclamation returns `Failed` (slot already quarantined in PMM).
    {
        let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
        let b = pmm.allocate_frames(1, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let pt1 = vmm.pt_slot_idx(&as_h, 1).unwrap();
        pmm.force_quarantine_slot_for_test(pt1 as usize);
        let stats_before = pmm.stats();

        let (destroy_error, unresolved_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
        assert_eq!(
            destroy_error,
            VmmError::PmmError(PmmError::ExtentQuarantined)
        );
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        // PT 0 was freed once; PT 1 (Failed) and PT 2 + root remain preserved in the slot.
        assert_eq!(
            vmm.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 2, true)
        );
        let stats_after = pmm.stats();
        assert_eq!(stats_after.free_frames, stats_before.free_frames + 1);
        assert_eq!(
            stats_after.allocated_frames,
            stats_before.allocated_frames - 1
        );
        assert_eq!(
            stats_after.quarantined_frames,
            stats_before.quarantined_frames
        );
        let _ = b;
    }

    // Case 2: PT-frame reclamation returns `Quarantined` (pinned PT frame in PMM).
    {
        let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
        let b = pmm.allocate_frames(1, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let pt1 = vmm.pt_slot_idx(&as_h, 1).unwrap();
        pmm.pin_slot_for_test(pt1 as usize);
        let stats_before = pmm.stats();

        let (destroy_error, unresolved_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
        assert_eq!(destroy_error, VmmError::InvalidLifecycleState);
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        // PT 0 was freed once; PT 1 (Quarantined) and PT 2 + root remain preserved in the slot.
        assert_eq!(
            vmm.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 2, true)
        );
        let stats_after = pmm.stats();
        assert_eq!(stats_after.free_frames, stats_before.free_frames + 1);
        assert_eq!(
            stats_after.quarantined_frames,
            stats_before.quarantined_frames + 1
        );
        assert_eq!(
            stats_after.allocated_frames,
            stats_before.allocated_frames - 2
        );
        let _ = b;
    }

    // Case 3: Root-frame reclamation returns `Quarantined` (pinned root frame in PMM).
    {
        let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
        let b = pmm.allocate_frames(1, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let root_slot = vmm.root_slot_idx(&as_h).unwrap();
        pmm.pin_slot_for_test(root_slot as usize);
        let stats_before = pmm.stats();

        let (destroy_error, unresolved_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
        assert_eq!(destroy_error, VmmError::InvalidLifecycleState);
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        // All 3 PTs were freed once; root (Quarantined) remains preserved in the slot.
        assert_eq!(
            vmm.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 0, true)
        );
        let stats_after = pmm.stats();
        assert_eq!(stats_after.free_frames, stats_before.free_frames + 3);
        assert_eq!(
            stats_after.quarantined_frames,
            stats_before.quarantined_frames + 1
        );
        assert_eq!(
            stats_after.allocated_frames,
            stats_before.allocated_frames - 4
        );
        let _ = b;
    }

    // Case 4: Root-frame reclamation returns `Failed` (root already quarantined in PMM).
    {
        let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
        let b = pmm.allocate_frames(1, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let root_slot = vmm.root_slot_idx(&as_h).unwrap();
        pmm.force_quarantine_slot_for_test(root_slot as usize);
        let stats_before = pmm.stats();

        let (destroy_error, unresolved_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
        assert_eq!(
            destroy_error,
            VmmError::PmmError(PmmError::ExtentQuarantined)
        );
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        // All 3 PTs were freed once; root (Failed) remains preserved in the slot.
        assert_eq!(
            vmm.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 0, true)
        );
        let stats_after = pmm.stats();
        assert_eq!(stats_after.free_frames, stats_before.free_frames + 3);
        assert_eq!(
            stats_after.allocated_frames,
            stats_before.allocated_frames - 3
        );
        assert_eq!(
            stats_after.quarantined_frames,
            stats_before.quarantined_frames
        );
        let _ = b;
    }

    // All 4 quarantined slots cannot be reused.
    let mut extras = Vec::new();
    for _ in 4..MAX_ADDRESS_SPACES {
        extras.push(vmm.create_address_space(&mut pmm, &mut mem).unwrap());
    }
    assert_eq!(
        vmm.create_address_space(&mut pmm, &mut mem),
        Err(VmmError::AddressSpaceCapacityExhausted)
    );
    for e in extras {
        vmm.destroy(&mut pmm, &mut mem, e).unwrap();
    }

    // Case 5: PMM accounting failure during `destroy` preserves all PT/root handles and never frees them.
    {
        let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
        let b = pmm.allocate_frames(1, 1).unwrap();
        vmm.map_user_range(
            &mut pmm,
            &mut mem,
            &tlb,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let root_frame = as_h.root_phys().start() / PAGE_SIZE;
        pmm.corrupt_free_frames_for_test(1);

        let (destroy_error, unresolved_handle) = vmm.destroy(&mut pmm, &mut mem, as_h).unwrap_err();
        assert_eq!(
            destroy_error,
            VmmError::PmmError(PmmError::AccountingInconsistency)
        );
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        assert_eq!(
            vmm.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 3, true)
        );
        let (free_exts, free_len) = pmm.free_extents_snapshot();
        for ext in &free_exts[..free_len] {
            let ext_end = ext.end_frame().unwrap();
            assert!(root_frame < ext.start_frame || root_frame >= ext_end);
        }
        let _ = b;
    }

    // Case 6: Free-list overlap with an allocated VMM frame during `destroy` fails closed,
    // preserves all PT/root handles, and blocks subsequent allocations from inconsistent PMM.
    {
        let (mut pmm2, mut vmm2, mut mem2, tlb2) = setup_kernel_vmm();
        let as_h = vmm2.create_address_space(&mut pmm2, &mut mem2).unwrap();
        let b = pmm2.allocate_frames(1, 1).unwrap();
        vmm2.map_user_range(
            &mut pmm2,
            &mut mem2,
            &tlb2,
            &as_h,
            ur,
            &b,
            0,
            MapPermissions::USER_RW,
        )
        .unwrap();
        let slot_idx = as_h.slot_idx();
        let root_frame = as_h.root_phys().start() / PAGE_SIZE;
        pmm2.inject_overlapping_free_extent_for_test(root_frame, 1);

        let (destroy_error, unresolved_handle) =
            vmm2.destroy(&mut pmm2, &mut mem2, as_h).unwrap_err();
        assert_eq!(
            destroy_error,
            VmmError::PmmError(PmmError::AccountingInconsistency)
        );
        assert_eq!(unresolved_handle.slot_idx(), slot_idx);
        assert_eq!(
            vmm2.space_state(&unresolved_handle),
            Ok(AddressSpaceState::Quarantined)
        );
        assert_eq!(
            vmm2.slot_state_and_unresolved_counts(slot_idx),
            (AddressSpaceState::Quarantined, 3, true)
        );
        assert_eq!(
            pmm2.allocate_frames(1, 1),
            Err(PmmError::AccountingInconsistency)
        );
        let _ = b;
    }
}

#[test]
fn vmm_unmap_pin_release_failure_quarantines_and_blocks_reuse() {
    let (mut pmm, mut vmm, mut mem, tlb) = setup_kernel_vmm();
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let b = pmm.allocate_frames(1, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &b,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    vmm.activate(&tlb, &as_h).unwrap();

    // Force-quarantine backing in PMM so `unpin_by_identity` fails after PTEs are cleared.
    pmm.force_quarantine_slot_for_test(b.slot_idx() as usize);
    let slot_idx = as_h.slot_idx();
    assert_eq!(
        vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, ur),
        Err(VmmError::PmmError(PmmError::ExtentQuarantined))
    );

    assert_eq!(vmm.space_state(&as_h), Ok(AddressSpaceState::Quarantined));
    assert_eq!(vmm.unresolved_pin_count(slot_idx), 1);

    // Quarantined space rejects activation, publication, mutation, and reclamation bypass.
    vmm.deactivate_to_kernel(&tlb).unwrap();
    assert_eq!(vmm.activate(&tlb, &as_h), Err(VmmError::NotPublished));
    assert_eq!(
        vmm.publish(&mem, &as_h),
        Err(VmmError::InvalidLifecycleState)
    );
    assert_eq!(
        vmm.protect_user_range(&mut mem, &tlb, &as_h, ur, MapPermissions::USER_R),
        Err(VmmError::InvalidLifecycleState)
    );
    assert_eq!(
        vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, ur),
        Err(VmmError::InvalidLifecycleState)
    );
    assert_eq!(
        vmm.unmap_and_reclaim_backing(&mut pmm, &mut mem, &tlb, &as_h, ur, b),
        Err(VmmError::NotMapped)
    );
    assert!(pmm.stats().quarantined_frames >= 1);
    assert_quarantined_slot_unreusable(&mut vmm, &mut pmm, &mut mem);
}

#[test]
fn wp14_vmm_uc_mmio_and_user_copy_pin_lifecycle() {
    let contract = make_contract();
    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut mem = MockPhysMem::new();
    let tlb = MockTlb::new();
    let layout = default_layout();

    // Reject MMIO overlapping Usable RAM.
    let usable_pa = contract.memory_map.get(0).unwrap().range.start();
    let mut vmm_bad = Box::new(VmmManager::uninit());
    assert_eq!(
        vmm_bad.init_kernel_space_with_mmio(
            &mut pmm,
            &mut mem,
            &tlb,
            &contract,
            layout,
            true,
            true,
            &[PlatformMmioRegion {
                virt_base: KERNEL_MMIO_LAPIC_VA,
                phys_base: usable_pa,
                page_count: 1,
            }],
        ),
        Err(VmmError::InvalidRange)
    );

    // Reject MMIO below KERNEL_MMIO_BASE.
    assert_eq!(
        vmm_bad.init_kernel_space_with_mmio(
            &mut pmm,
            &mut mem,
            &tlb,
            &contract,
            layout,
            true,
            true,
            &[PlatformMmioRegion {
                virt_base: KERNEL_HALF_BASE,
                phys_base: 0xFEE0_0000,
                page_count: 1,
            }],
        ),
        Err(VmmError::InvalidRange)
    );

    // Valid UC MMIO maps with PWT=1, PCD=1, PAT=0, NX=1, U=0.
    let mut vmm = Box::new(VmmManager::uninit());
    vmm.init_kernel_space_with_mmio(
        &mut pmm,
        &mut mem,
        &tlb,
        &contract,
        layout,
        true,
        true,
        &[PlatformMmioRegion {
            virt_base: KERNEL_MMIO_LAPIC_VA,
            phys_base: 0xFEE0_0000,
            page_count: 1,
        }],
    )
    .unwrap();
    let pte = vmm
        .translate_software(&mem, vmm.stats().kernel_root_phys, KERNEL_MMIO_LAPIC_VA)
        .unwrap();
    assert_eq!(pte.phys_addr(), 0xFEE0_0000);
    assert_ne!(pte.raw() & PTE_WRITE_THROUGH, 0);
    assert_ne!(pte.raw() & PTE_CACHE_DISABLE, 0);
    assert_eq!(pte.raw() & PTE_HUGE_PAGE, 0);
    assert_eq!(pte.raw() & PTE_USER, 0);
    assert_ne!(pte.raw() & PTE_NO_EXECUTE, 0);

    // Verify `init_kernel_space_with_discovery` clears `PML4[0]`, reclaims all 3 scratch PT
    // frames (free frame count matches direct `init_kernel_space_with_mmio`), and installs UC MMIO.
    let mut pmm_disc = Box::new(PmmAllocator::uninit());
    pmm_disc.init_from_boot_contract(&contract).unwrap();
    let mut mem_disc = MockPhysMem::new();
    let tlb_disc = MockTlb::new();
    let mut vmm_disc = Box::new(VmmManager::uninit());
    let (_, host_read_err) = vmm_disc
        .init_kernel_space_with_discovery(
            &mut pmm_disc,
            &mut mem_disc,
            &tlb_disc,
            &contract,
            layout,
            true,
            true,
            &[],
            |read_phys| {
                let mut b = [0u8; 8];
                let err = read_phys(0x0FEC_9014, &mut b);
                (
                    err,
                    [
                        PlatformMmioRegion {
                            virt_base: KERNEL_MMIO_LAPIC_VA,
                            phys_base: 0xFEE0_0000,
                            page_count: 1,
                        },
                        PlatformMmioRegion {
                            virt_base: 0,
                            phys_base: 0,
                            page_count: 0,
                        },
                    ],
                    1,
                )
            },
        )
        .unwrap();
    assert_eq!(host_read_err, Err(VmmError::HardwareAccessFailed));
    assert_eq!(pmm_disc.stats().free_frames, pmm.stats().free_frames);
    // SAFETY: `kernel_root_phys` is a valid Kernel-owned PML4 in `mem_disc`.
    let disc_root = unsafe { mem_disc.page_ref(vmm_disc.stats().kernel_root_phys) }.unwrap();
    assert!(!disc_root.entries[0].is_present());
    let disc_pte = vmm_disc
        .translate_software(
            &mem_disc,
            vmm_disc.stats().kernel_root_phys,
            KERNEL_MMIO_LAPIC_VA,
        )
        .unwrap();
    assert_eq!(disc_pte.phys_addr(), 0xFEE0_0000);
    assert_ne!(disc_pte.raw() & PTE_CACHE_DISABLE, 0);

    // Cross-page pin_user_copy_range + partial rollback on unmapped 2nd page + pin blocks unmap.
    let as_h = vmm.create_address_space(&mut pmm, &mut mem).unwrap();
    let f1 = pmm.allocate_frames(1, 1).unwrap();
    let ur = VirtRange::from_base_pages(0x0040_0000, 1).unwrap();
    vmm.map_user_range(
        &mut pmm,
        &mut mem,
        &tlb,
        &as_h,
        ur,
        &f1,
        0,
        MapPermissions::USER_RW,
    )
    .unwrap();
    vmm.publish(&mem, &as_h).unwrap();
    let tpin = vmm.pin_for_thread(&as_h).unwrap();
    // Straddling into unmapped 2nd page must fail and roll back page-1 copy pin.
    assert_eq!(
        vmm.pin_user_copy_range_by_pin(&tpin, 0x0040_0FF0, 32, false),
        Err(VmmError::UserCopyUnmapped)
    );
    let cpin = vmm
        .pin_user_copy_range_by_pin(&tpin, 0x0040_0100, 64, true)
        .unwrap();
    assert_eq!(
        vmm.unmap_user_range(&mut pmm, &mut mem, &tlb, &as_h, ur),
        Err(VmmError::AddressSpaceActive)
    );
    vmm.unpin_user_copy_range(cpin).unwrap();
    vmm.unpin_for_thread(tpin).unwrap();
    vmm.unmap_and_reclaim_backing(&mut pmm, &mut mem, &tlb, &as_h, ur, f1)
        .unwrap();
    vmm.destroy_preserving(&mut pmm, &mut mem, as_h).unwrap();
}
