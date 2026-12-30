// SPDX-License-Identifier: GPL-2.0-or-later

//! Process loader rollback, VMM/PMM conservation, and WP-13 `FpuCpuState` admission tests
//! (relocated from `diag::service_proto` to match module ownership).

use core::cell::Cell;
use std::boxed::Box;
use std::collections::BTreeMap;

use crate::cap::RevocationAuthority;
use crate::domain::DomainManager;
use crate::loader::{
    LoadError, LoadUserParams, UnresolvedExtent, load_and_spawn_user_process,
    load_and_spawn_user_process_checked,
};
use crate::pmm::PmmAllocator;
use crate::proc::ProcessManager;
use crate::sched::Scheduler;
use crate::syscall::ABI_VERSION_1;
use crate::thread::{KernelStackDescriptor, ThreadManager, ThreadPriority};
use crate::vmm::{
    HardwareTlb, KernelLayoutInfo, PageTable, PageTableEntry, PhysPageAccessor, VirtRange,
    VmmError, VmmManager,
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
}
impl PhysPageAccessor for MockPhysMem {
    unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
        self.pages
            .get(&phys_addr)
            .map(|b| b.as_ref())
            .ok_or(VmmError::HardwareAccessFailed)
    }
    unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
        self.pages.entry(phys_addr).or_insert_with(|| {
            Box::new(PageTable {
                entries: [PageTableEntry::EMPTY; 512],
            })
        });
        self.pages
            .get_mut(&phys_addr)
            .map(|b| b.as_mut())
            .ok_or(VmmError::HardwareAccessFailed)
    }
}
struct NoopTlb(Cell<u64>);
impl HardwareTlb for NoopTlb {
    fn read_cr3(&self) -> u64 {
        self.0.get()
    }
    fn write_cr3(&self, root_phys: u64) {
        self.0.set(root_phys);
    }
    fn invlpg(&self, _va: u64) {}
}

fn make_valid_static_elf() -> [u8; 0x1000 + 64] {
    let mut elf = [0u8; 0x1000 + 64];
    elf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EI_VERSION
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    elf[20..24].copy_from_slice(&1u32.to_le_bytes()); // e_version
    elf[24..32].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // e_entry
    elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    elf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    elf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

    let ph = 64;
    elf[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    elf[ph + 4..ph + 8].copy_from_slice(&(0x1u32 | 0x4u32).to_le_bytes()); // PF_R | PF_X
    elf[ph + 8..ph + 16].copy_from_slice(&0x1000u64.to_le_bytes()); // p_offset
    elf[ph + 16..ph + 24].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // p_vaddr
    elf[ph + 24..ph + 32].copy_from_slice(&0x0040_1000u64.to_le_bytes()); // p_paddr
    elf[ph + 32..ph + 40].copy_from_slice(&16u64.to_le_bytes()); // p_filesz
    elf[ph + 40..ph + 48].copy_from_slice(&16u64.to_le_bytes()); // p_memsz
    elf[ph + 48..ph + 56].copy_from_slice(&0x1000u64.to_le_bytes()); // p_align
    elf
}

#[test]
fn wp11_startup_failure_rollback_no_runnable_thread() {
    use crate::boot::{
        BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
        PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
    };
    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: `uninit.as_mut_ptr()` is valid, properly aligned, and exclusively owned for writes.
    unsafe {
        BootContract::init_empty_at(uninit.as_mut_ptr());
    }
    // SAFETY: `init_empty_at` initializes every field of `BootContract`.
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
        range: PhysRange::from_base_len(0x400_000, 128 * 4096, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;

    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();

    let mut mem = MockPhysMem::new();
    let tlb = NoopTlb(Cell::new(0));
    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    };
    let mut vmm = Box::new(VmmManager::uninit());
    vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
        .unwrap();
    let after_kernel = pmm.stats();
    assert_eq!(
        after_kernel.free_frames + after_kernel.allocated_frames + after_kernel.quarantined_frames,
        after_kernel.total_admitted_frames
    );

    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    #[repr(C, align(64))]
    struct TestFpuBuf([u8; 4096]);
    let mut fpu_buf_a = TestFpuBuf([0u8; 4096]);
    let mut fpu_buf_b = TestFpuBuf([0u8; 4096]);
    let mut fpu_buf_c = TestFpuBuf([0u8; 4096]);
    let mut fpu_buf_d = TestFpuBuf([0u8; 4096]);
    let make_test_fpu = |pmm: &mut PmmAllocator, buf: &mut [u8]| {
        let ext = pmm.allocate_frames(1, 1).unwrap();
        crate::arch::x86_64::fpu::FpuStateHandle::from_test_buffer(
            ext,
            buf,
            512,
            crate::arch::x86_64::fpu::SaveMode::Fxsave,
            0,
            0,
        )
        .unwrap()
    };

    // 0. D8: Missing FpuStateHandle rejected BEFORE allocating any resource.
    let valid_elf = make_valid_static_elf();
    let no_fpu_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1101,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: None,
        },
    )
    .unwrap_err();
    assert_eq!(no_fpu_err.primary, LoadError::MissingFpuState);
    assert!(no_fpu_err.process.is_none());
    assert_eq!(pmm.stats().allocated_frames, after_kernel.allocated_frames);

    // 1. Pre-allocation rejection on malformed ELF leaves state & accounting untouched.
    let bad_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_a.0);
    let bad_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1102,
            elf_bytes: b"NOT_AN_ELF",
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(bad_fpu),
        },
    )
    .unwrap_err();
    assert!(matches!(bad_err.primary, LoadError::Elf(_)));
    assert!(bad_err.cleanup.extent_quarantined);
    assert_eq!(bad_err.unresolved_extent_count, 1);
    assert!(bad_err.process.is_none());
    assert!(fpu_buf_a.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
    let after_bad = pmm.stats();
    // `bad_fpu` held 1 frame and was scrubbed & quarantined inside the loader on rejection.
    assert_eq!(after_bad.allocated_frames, after_kernel.allocated_frames);
    assert_eq!(
        after_bad.quarantined_frames,
        after_kernel.quarantined_frames + 1
    );
    assert_eq!(
        after_bad.free_frames + after_bad.allocated_frames + after_bad.quarantined_frames,
        after_kernel.total_admitted_frames
    );
    assert_eq!(sched.runnable_count().unwrap(), 0);
    let after_step1 = pmm.stats();

    // 2. Genuine partial-startup rollback: valid ELF passes validation, creates
    //    AddressSpace, maps segments/stack/bootinfo, creates Process/Domain/Thread,
    //    publishes & pins AddressSpace, then fails deterministically at
    //    `initialize_user_thread` due to an invalid Kernel stack descriptor.
    //    T-H05: FpuStateHandle is scrubbed & explicitly quarantined on rollback.
    let partial_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_a.0);
    let partial_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1103,
            elf_bytes: &valid_elf,
            hhdm_offset: 0, // host test skips HHDM writes
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(partial_fpu),
        },
    )
    .unwrap_err();
    assert_eq!(partial_err.primary, LoadError::ThreadInitFailed);
    assert!(partial_err.cleanup.extent_quarantined);
    assert_eq!(partial_err.unresolved_extent_count, 1);
    assert!(fpu_buf_a.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
    let aborted_pid = partial_err.process.expect("process was allocated");
    assert!(procs.discover_ready(aborted_pid).is_err());
    assert_eq!(sched.runnable_count().unwrap(), 0);

    // Complete PMM conservation: 6 mapped frames remain allocated, 1 FPU frame quarantined.
    let after_partial = pmm.stats();
    assert_eq!(
        after_partial.free_frames
            + after_partial.allocated_frames
            + after_partial.quarantined_frames,
        after_kernel.total_admitted_frames
    );
    assert_eq!(
        after_partial.allocated_frames,
        after_step1.allocated_frames + 6
    );
    assert_eq!(
        after_partial.quarantined_frames,
        after_step1.quarantined_frames + 1
    );
    assert_eq!(after_partial.free_frames, after_step1.free_frames - 7);

    // 3. Deterministic post-allocation `vmm.destroy_preserving()` failure:
    //    First count exact `page_mut` calls needed for a load that reaches
    //    `initialize_user_thread` (AddressSpace + PT_LOAD + stack + bootinfo + publish).
    struct CountingPhysMem<'a> {
        inner: &'a mut MockPhysMem,
        mut_calls: Cell<usize>,
        fail_at_mut: usize,
    }
    impl PhysPageAccessor for CountingPhysMem<'_> {
        unsafe fn page_ref(&self, phys_addr: u64) -> Result<&PageTable, VmmError> {
            if self.fail_at_mut > 0 && self.mut_calls.get() >= self.fail_at_mut {
                return Err(VmmError::HardwareAccessFailed);
            }
            // SAFETY: Delegates to `MockPhysMem` respecting `PhysPageAccessor` contract.
            unsafe { self.inner.page_ref(phys_addr) }
        }
        unsafe fn page_mut(&mut self, phys_addr: u64) -> Result<&mut PageTable, VmmError> {
            let next = self.mut_calls.get() + 1;
            self.mut_calls.set(next);
            if self.fail_at_mut > 0 && next >= self.fail_at_mut {
                return Err(VmmError::HardwareAccessFailed);
            }
            // SAFETY: Delegates to `MockPhysMem` respecting `PhysPageAccessor` contract.
            unsafe { self.inner.page_mut(phys_addr) }
        }
    }
    let count_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_b.0);
    let mut counting_mem = CountingPhysMem {
        inner: &mut mem,
        mut_calls: Cell::new(0),
        fail_at_mut: 0,
    };
    let count_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut counting_mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1104,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(count_fpu),
        },
    )
    .unwrap_err();
    assert_eq!(count_err.primary, LoadError::ThreadInitFailed);
    let total_muts_with_destroy = counting_mem.mut_calls.get();
    assert!(total_muts_with_destroy > 1);
    let before_destroy_fail = pmm.stats();

    // Fail on the last `page_mut` call so AddressSpace creation, all 3 user extent
    // mappings, and `publish` succeed, `initialize_user_thread` fails, AND
    // `vmm.destroy_preserving()` itself fails during rollback!
    let destroy_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_c.0);
    let mut destroy_fail_mem = CountingPhysMem {
        inner: &mut mem,
        mut_calls: Cell::new(0),
        fail_at_mut: total_muts_with_destroy,
    };
    let destroy_fail_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut destroy_fail_mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1105,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(destroy_fpu),
        },
    )
    .unwrap_err();
    assert_eq!(destroy_fail_err.primary, LoadError::ThreadInitFailed);
    assert!(destroy_fail_err.cleanup.destroy_failed);
    let retained_as = destroy_fail_err
        .unresolved_address_space
        .expect("failed vmm.destroy must retain AddressSpaceHandle");
    assert_eq!(retained_as.root_phys().len(), 4096);
    let failed_pid = destroy_fail_err.process.expect("process was allocated");
    assert!(procs.discover_ready(failed_pid).is_err());
    assert_eq!(sched.runnable_count().unwrap(), 0);
    let after_destroy_fail = pmm.stats();
    assert_eq!(
        after_destroy_fail.free_frames
            + after_destroy_fail.allocated_frames
            + after_destroy_fail.quarantined_frames,
        after_kernel.total_admitted_frames
    );
    assert!(after_destroy_fail.allocated_frames > before_destroy_fail.allocated_frames);

    // 4. Deterministic quarantined `FrameExtentHandle` retention on `VmmMapFailed`.
    let map_fpu = make_test_fpu(&mut pmm, &mut fpu_buf_d.0);
    let mut fail_map_mem = CountingPhysMem {
        inner: &mut mem,
        mut_calls: Cell::new(0),
        fail_at_mut: 5,
    };
    let compound_err = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut fail_map_mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        LoadUserParams {
            service_tag: 0x1106,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 0,
                top: 0,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(map_fpu),
        },
    )
    .unwrap_err();
    assert_eq!(compound_err.primary, LoadError::VmmMapFailed);
    assert!(compound_err.cleanup.extent_quarantined);
    assert_eq!(compound_err.unresolved_extent_count, 2);
    assert!(matches!(
        compound_err.unresolved_extents[0],
        Some(UnresolvedExtent::Quarantined(ref h)) if h.frame_count() >= 1
    ));
    assert!(matches!(
        compound_err.unresolved_extents[1],
        Some(UnresolvedExtent::Quarantined(ref h)) if h.frame_count() == 1
    ));
    assert!(fpu_buf_d.0.iter().all(|&b| b == 0)); // scrubbed before reclaim!
    assert_eq!(sched.runnable_count().unwrap(), 0);
    let after_compound = pmm.stats();
    assert_eq!(
        after_compound.free_frames
            + after_compound.allocated_frames
            + after_compound.quarantined_frames,
        after_kernel.total_admitted_frames
    );
    // Both uncertain extents (mapped segment + FPU state) are explicitly quarantined.
    assert!(after_compound.quarantined_frames >= after_destroy_fail.quarantined_frames + 2);
}

#[test]
fn th10_load_and_spawn_denies_savemode_none_and_unready_with_pmm_conservation() {
    use crate::arch::x86_64::fpu::{
        FpCpuSnapshot, FpuCpuState, FpuStateHandle, LEAF1_ECX_AVX, LEAF1_ECX_SSE3,
        LEAF1_ECX_SSE4_1, LEAF1_ECX_SSE4_2, LEAF1_ECX_SSSE3, LEAF1_ECX_XSAVE, LEAF1_EDX_FPU,
        LEAF1_EDX_FXSR, LEAF1_EDX_MMX, LEAF1_EDX_SSE, LEAF1_EDX_SSE2, LEAF7_EBX_AVX2,
        LEAFD1_EAX_XSAVEOPT, MAX_SUPPORTED_XSAVE_SIZE, SaveMode, XCR0_AVX, XCR0_SSE, XCR0_X87,
        XsaveComponent, parse_fp_hardware_caps, plan_fp_init,
    };
    use crate::boot::{
        BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
        PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
    };

    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: `uninit` points to writable aligned storage for `BootContract`.
    unsafe { BootContract::init_empty_at(uninit.as_mut_ptr()) };
    // SAFETY: `init_empty_at` initialized every field of `BootContract`.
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
        range: PhysRange::from_base_len(0x400_000, 128 * 4096, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;

    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut mem = MockPhysMem::new();
    let tlb = NoopTlb(Cell::new(0));
    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    };
    let mut vmm = Box::new(VmmManager::uninit());
    vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
        .unwrap();
    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched = Scheduler::new();
    sched.init().unwrap();
    let valid_elf = make_valid_static_elf();

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    let mk_binfo = || crate::syscall::UserBootInfo {
        size: 64,
        version: ABI_VERSION_1,
        abi_version: ABI_VERSION_1,
        flags: 0,
        diag_handle: 0,
        diag_cap: 0,
        ipc_ep_handle: 0,
        ipc_ep_cap: 0,
        heap_base: 0,
        reserved: 0,
    };
    let mk_params = |fpu_state: Option<FpuStateHandle>| LoadUserParams {
        service_tag: 0x1310,
        elf_bytes: &valid_elf,
        hhdm_offset: 0,
        kstack: KernelStackDescriptor {
            bottom: 0,
            top: 0,
            backing: None,
        },
        trampoline: dummy_tramp,
        user_enter: 0,
        priority: ThreadPriority::Normal,
        boot_info: mk_binfo(),
        fpu_state,
    };

    // 1. Unready FpuCpuState denies admission before any allocation.
    let unready = FpuCpuState::uninit();
    let before = pmm.stats();
    let err = load_and_spawn_user_process_checked(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        &unready,
        mk_params(None),
    )
    .unwrap_err();
    assert_eq!(err.primary, LoadError::MissingFpuState);
    assert!(err.process.is_none());
    assert_eq!(pmm.stats(), before);
    assert_eq!(sched.runnable_count().unwrap(), 0);

    // 2. Finalized SaveMode::None denies admission with zero allocation.
    let none_snap = FpCpuSnapshot {
        max_basic_leaf: 1,
        max_ext_leaf: 0x8000_0008,
        vendor: *b"GenuineIntel",
        leaf1_edx: LEAF1_EDX_FPU | LEAF1_EDX_SSE | LEAF1_EDX_SSE2, // no FXSR
        leaf1_ecx: 0,
        leaf7_ebx: 0,
        leafd0_eax: 0,
        leafd0_ebx: 0,
        leafd0_ecx: 0,
        leafd0_edx: 0,
        leafd1_eax: 0,
        avx_component: None,
        ext8_ebx: 0,
        cr0: 0,
        cr4: 0,
    };
    let none_cpu = FpuCpuState::uninit();
    none_cpu
        .publish_once(
            &plan_fp_init(
                &parse_fp_hardware_caps(&none_snap),
                0,
                MAX_SUPPORTED_XSAVE_SIZE,
            ),
            0,
        )
        .unwrap();
    let err_none = load_and_spawn_user_process_checked(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        &none_cpu,
        mk_params(None),
    )
    .unwrap_err();
    assert_eq!(err_none.primary, LoadError::MissingFpuState);
    assert!(err_none.process.is_none());
    assert_eq!(pmm.stats(), before);

    // 3. SaveMode::None with caller-supplied FpuStateHandle scrubs & quarantines it.
    #[repr(C, align(64))]
    struct AlignedBuf([u8; 4096]);
    let mut buf = AlignedBuf([0xCCu8; 4096]);
    let ext = pmm.allocate_frames(1, 1).unwrap();
    let fh =
        FpuStateHandle::from_test_buffer(ext, &mut buf.0, 512, SaveMode::Fxsave, 0, 0).unwrap();
    let err_fh = load_and_spawn_user_process_checked(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        &none_cpu,
        mk_params(Some(fh)),
    )
    .unwrap_err();
    assert_eq!(err_fh.primary, LoadError::MissingFpuState);
    assert!(err_fh.cleanup.extent_quarantined);
    assert_eq!(err_fh.unresolved_extent_count, 1);
    assert!(buf.0.iter().all(|&b| b == 0));
    assert_eq!(pmm.stats().allocated_frames, before.allocated_frames);
    assert_eq!(
        pmm.stats().quarantined_frames,
        before.quarantined_frames + 1
    );

    // 4. Mode mismatch (Fxsave handle vs Xsaveopt CPU) rejected before allocation.
    let xsave_snap = FpCpuSnapshot {
        max_basic_leaf: 0x0D,
        max_ext_leaf: 0x8000_0008,
        vendor: *b"GenuineIntel",
        leaf1_edx: LEAF1_EDX_FPU | LEAF1_EDX_MMX | LEAF1_EDX_FXSR | LEAF1_EDX_SSE | LEAF1_EDX_SSE2,
        leaf1_ecx: LEAF1_ECX_SSE3
            | LEAF1_ECX_SSSE3
            | LEAF1_ECX_SSE4_1
            | LEAF1_ECX_SSE4_2
            | LEAF1_ECX_XSAVE
            | LEAF1_ECX_AVX,
        leaf7_ebx: LEAF7_EBX_AVX2,
        leafd0_eax: (XCR0_X87 | XCR0_SSE | XCR0_AVX) as u32,
        leafd0_ebx: 576,
        leafd0_ecx: 832,
        leafd0_edx: 0,
        leafd1_eax: LEAFD1_EAX_XSAVEOPT,
        avx_component: Some(XsaveComponent {
            index: 2,
            size: 256,
            offset: 576,
            ecx: 0,
        }),
        ext8_ebx: 0,
        cr0: 0,
        cr4: 0,
    };
    let xsave_cpu = FpuCpuState::uninit();
    xsave_cpu
        .publish_once(
            &plan_fp_init(
                &parse_fp_hardware_caps(&xsave_snap),
                0,
                MAX_SUPPORTED_XSAVE_SIZE,
            ),
            832,
        )
        .unwrap();
    let before_mismatch = pmm.stats();
    let ext2 = pmm.allocate_frames(1, 1).unwrap();
    let fh2 =
        FpuStateHandle::from_test_buffer(ext2, &mut buf.0, 512, SaveMode::Fxsave, 0, 0).unwrap();
    let err_mismatch = load_and_spawn_user_process_checked(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched,
        &xsave_cpu,
        mk_params(Some(fh2)),
    )
    .unwrap_err();
    assert_eq!(err_mismatch.primary, LoadError::MissingFpuState);
    assert!(err_mismatch.cleanup.extent_quarantined);
    assert!(buf.0.iter().all(|&b| b == 0));
    assert_eq!(
        pmm.stats().allocated_frames,
        before_mismatch.allocated_frames
    );
    assert_eq!(
        pmm.stats().quarantined_frames,
        before_mismatch.quarantined_frames + 1
    );
}

#[test]
fn wp13_process_loader_rollback_unpins_and_aborts_on_init_and_commit_failures() {
    use crate::arch::x86_64::fpu::{FpuStateHandle, SaveMode};
    use crate::boot::{
        BootContract, BootloaderInfo, BoundedBytes, CapacityKind, KernelImageInfo, MemoryClass,
        PhysAddrWidth, PhysRange, RawMemoryRegion, normalize_memory_map_into,
    };
    use crate::thread::MAX_THREADS;

    let w = PhysAddrWidth::new(36).unwrap();
    let mut uninit = Box::<BootContract>::new_uninit();
    // SAFETY: `uninit` points to writable aligned storage for `BootContract`.
    unsafe { BootContract::init_empty_at(uninit.as_mut_ptr()) };
    // SAFETY: `init_empty_at` initialized every field of `BootContract`.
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
        range: PhysRange::from_base_len(0x400_000, 256 * 4096, w).unwrap(),
        class: MemoryClass::Usable,
    }];
    let mut diags = contract.diagnostics;
    normalize_memory_map_into(&raw, &[], w, &mut diags, &mut contract.memory_map).unwrap();
    contract.diagnostics = diags;

    let mut pmm = Box::new(PmmAllocator::uninit());
    pmm.init_from_boot_contract(&contract).unwrap();
    let mut mem = MockPhysMem::new();
    let tlb = NoopTlb(Cell::new(0));
    let layout = KernelLayoutInfo {
        text: VirtRange::from_base_pages(0xFFFF_FFFF_8000_0000, 2).unwrap(),
        rodata: VirtRange::from_base_pages(0xFFFF_FFFF_8000_2000, 2).unwrap(),
        data: VirtRange::from_base_pages(0xFFFF_FFFF_8000_4000, 2).unwrap(),
        kernel_phys_base: 0x200_000,
        kernel_virt_base: 0xFFFF_FFFF_8000_0000,
        hhdm_offset: 0xFFFF_8000_0000_0000,
    };
    let mut vmm = Box::new(VmmManager::uninit());
    vmm.init_kernel_space(&mut pmm, &mut mem, &tlb, &contract, layout, true, true)
        .unwrap();
    let valid_elf = make_valid_static_elf();

    unsafe extern "C" fn dummy_tramp() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    #[repr(C, align(64))]
    struct AlignedBuf([u8; 4096]);
    #[repr(C, align(16))]
    struct AlignedStack([u8; 32 * 1024]);
    let mut fpu_buf = AlignedBuf([0xAAu8; 4096]);
    let mut kstack_buf = Box::new(AlignedStack([0u8; 32 * 1024]));
    let ks_len = kstack_buf.0.len();
    let ks_bot = kstack_buf.0.as_mut_ptr() as usize;
    let ks_top = ks_bot + ks_len;

    // A. Failure at commit_process (uninitialized Scheduler): must unpin AddressSpacePin
    //    before vmm.destroy_preserving, scrub/quarantine FPU handle, and abort Thread/Domain/Process!
    let domains = DomainManager::new();
    let revocation = RevocationAuthority::new();
    let procs = ProcessManager::new();
    let threads = ThreadManager::new();
    let sched_uninit = Scheduler::new();
    let ext_a = pmm.allocate_frames(1, 1).unwrap();
    let fh_a = FpuStateHandle::from_test_buffer(ext_a, &mut fpu_buf.0, 512, SaveMode::Fxsave, 0, 0)
        .unwrap();
    let err_commit = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched_uninit,
        LoadUserParams {
            service_tag: 0x1320,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: ks_bot,
                top: ks_top,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(fh_a),
        },
    )
    .unwrap_err();
    assert_eq!(err_commit.primary, LoadError::ProcessCreateFailed);
    assert!(!err_commit.cleanup.unpin_failed);
    assert!(!err_commit.cleanup.destroy_failed);
    assert!(!err_commit.cleanup.abort_failed);
    assert!(err_commit.unresolved_address_space.is_none());
    assert!(err_commit.cleanup.extent_quarantined);
    assert!(fpu_buf.0.iter().all(|&b| b == 0));

    // Prove zero ThreadSlot leak: all MAX_THREADS slots remain allocatable.
    let kw = domains.create_kernel_worker_context().unwrap();
    let mut tids = std::vec::Vec::new();
    for _ in 0..MAX_THREADS {
        tids.push(
            threads
                .allocate_thread(&domains, kw.domain_id, None, ThreadPriority::Normal)
                .unwrap(),
        );
    }
    for t in tids {
        let _ = threads.abort_uncommitted(t).unwrap();
    }

    // B. Failure at initialize_user_thread (misaligned kstack): must abort unattached
    //    ThreadSlot so all MAX_THREADS slots remain allocatable.
    let sched_ok = Scheduler::new();
    sched_ok.init().unwrap();
    let ext_b = pmm.allocate_frames(1, 1).unwrap();
    let fh_b = FpuStateHandle::from_test_buffer(ext_b, &mut fpu_buf.0, 512, SaveMode::Fxsave, 0, 0)
        .unwrap();
    let err_init = load_and_spawn_user_process(
        &mut pmm,
        &mut vmm,
        &mut mem,
        &tlb,
        &domains,
        &revocation,
        &procs,
        &threads,
        &sched_ok,
        LoadUserParams {
            service_tag: 0x1321,
            elf_bytes: &valid_elf,
            hhdm_offset: 0,
            kstack: KernelStackDescriptor {
                bottom: 1,
                top: 1,
                backing: None,
            },
            trampoline: dummy_tramp,
            user_enter: 0,
            priority: ThreadPriority::Normal,
            boot_info: crate::syscall::UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 0,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            },
            fpu_state: Some(fh_b),
        },
    )
    .unwrap_err();
    assert_eq!(err_init.primary, LoadError::ThreadInitFailed);
    assert!(!err_init.cleanup.unpin_failed);
    assert!(!err_init.cleanup.destroy_failed);
    assert!(!err_init.cleanup.abort_failed);
    assert!(err_init.unresolved_address_space.is_none());
    assert!(err_init.cleanup.extent_quarantined);
    assert!(fpu_buf.0.iter().all(|&b| b == 0));

    let mut tids2 = std::vec::Vec::new();
    for _ in 0..MAX_THREADS {
        tids2.push(
            threads
                .allocate_thread(&domains, kw.domain_id, None, ThreadPriority::Normal)
                .unwrap(),
        );
    }
    for t in tids2 {
        let _ = threads.abort_uncommitted(t).unwrap();
    }
}

#[test]
fn wp14_elf64_negative_error_matrix() {
    use crate::loader::elf64::{
        ElfError, MAX_USER_ELF_SIZE, PF_R, PF_W, PF_X, validate_static_elf64,
    };

    assert_eq!(validate_static_elf64(&[]), Err(ElfError::ImageEmpty));
    assert_eq!(
        validate_static_elf64(&std::vec![0u8; MAX_USER_ELF_SIZE + 1]),
        Err(ElfError::ImageTooLarge)
    );
    assert_eq!(
        validate_static_elf64(&[0u8; 32]),
        Err(ElfError::HeaderTruncated)
    );

    let mut base = make_valid_static_elf();
    assert!(validate_static_elf64(&base).is_ok());

    let mut e = base;
    e[0] = b'X';
    assert_eq!(validate_static_elf64(&e), Err(ElfError::InvalidMagic));
    e = base;
    e[4] = 1;
    assert_eq!(validate_static_elf64(&e), Err(ElfError::UnsupportedClass));
    e = base;
    e[5] = 2;
    assert_eq!(validate_static_elf64(&e), Err(ElfError::UnsupportedEndian));
    e = base;
    e[6] = 2;
    assert_eq!(validate_static_elf64(&e), Err(ElfError::UnsupportedVersion));
    e = base;
    e[18..20].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(validate_static_elf64(&e), Err(ElfError::UnsupportedMachine));
    e = base;
    e[52..54].copy_from_slice(&32u16.to_le_bytes());
    assert_eq!(validate_static_elf64(&e), Err(ElfError::InvalidHeaderSize));
    e = base;
    e[54..56].copy_from_slice(&40u16.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::InvalidPhdrEntrySize)
    );
    e = base;
    e[56..58].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(validate_static_elf64(&e), Err(ElfError::TooManyPhdrs));
    e = base;
    e[32..40].copy_from_slice(&0xFFFF_u64.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::PhdrTableOutOfBounds)
    );

    // W^X violation
    e = base;
    e[64 + 4..64 + 8].copy_from_slice(&(PF_R | PF_W | PF_X).to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::WritableAndExecutable)
    );
    // Zero-sized segment
    e = base;
    e[64 + 40..64 + 48].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(validate_static_elf64(&e), Err(ElfError::ZeroSizedSegment));
    // File size > mem size
    e = base;
    e[64 + 32..64 + 40].copy_from_slice(&0x2000u64.to_le_bytes());
    e[64 + 40..64 + 48].copy_from_slice(&0x1000u64.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::SegmentSizeMismatch)
    );
    // Segment file out of bounds
    e = base;
    e[64 + 8..64 + 16].copy_from_slice(&0x1000u64.to_le_bytes());
    e[64 + 32..64 + 40].copy_from_slice(&0x1000u64.to_le_bytes());
    e[64 + 40..64 + 48].copy_from_slice(&0x1000u64.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::SegmentFileOutOfBounds)
    );
    // Alignment mismatch
    e = base;
    e[64 + 16..64 + 24].copy_from_slice(&0x40_0001u64.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::SegmentAlignmentMismatch)
    );
    // Address out of range
    e = base;
    e[64 + 16..64 + 24].copy_from_slice(&0x1000u64.to_le_bytes());
    assert_eq!(
        validate_static_elf64(&e),
        Err(ElfError::SegmentAddressOutOfRange)
    );
    // Segment overflow
    e = base;
    e[64 + 16..64 + 24].copy_from_slice(&0xFFFF_FFFF_FFFF_F000u64.to_le_bytes());
    e[64 + 40..64 + 48].copy_from_slice(&0x2000u64.to_le_bytes());
    assert_eq!(validate_static_elf64(&e), Err(ElfError::SegmentOverflow));
    // No load segments
    base[64..68].copy_from_slice(&0u32.to_le_bytes()); // PT_NULL
    assert_eq!(validate_static_elf64(&base), Err(ElfError::NoLoadSegments));
}
