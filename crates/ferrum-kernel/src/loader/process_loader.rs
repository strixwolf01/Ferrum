// SPDX-License-Identifier: GPL-2.0-or-later

//! Staged static ELF64 loader connecting `validate_static_elf64` to the real
//! `VmmManager`, `PmmAllocator`, `ProcessManager`, `DomainManager`,
//! `ThreadManager::initialize_user_thread`, and `Scheduler` (`WP-10-DESIGN.md` §10).

use crate::arch::x86_64::gdt_tss::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::cap::RevocationAuthority;
use crate::domain::{DomainKind, DomainManager, ManagedDomainId};
use crate::pmm::{FrameExtentHandle, PmmAllocator, ReclamationEvidence};
use crate::proc::{ProcessId, ProcessManager};
use crate::sched::Scheduler;
use crate::syscall::{SyscallFrame, UserBootInfo};
use crate::thread::{
    KernelStackDescriptor, ProcessRef, ThreadAddressSpace, ThreadId, ThreadManager, ThreadPriority,
};
use crate::vmm::paging::{HardwareTlb, MapPermissions, PhysPageAccessor, VirtRange};
use crate::vmm::{AddressSpaceHandle, VmmManager};

use super::elf64::{ElfError, PAGE_SIZE, ValidatedElf64, validate_static_elf64};

pub const DEFAULT_USER_STACK_BASE: u64 = 0x0000_0000_0080_0000;
pub const DEFAULT_USER_STACK_PAGES: u64 = 4;
pub const DEFAULT_USER_BOOT_INFO_VA: u64 = 0x0000_0000_0081_0000;

/// Errors returned by [`load_and_spawn_user_process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    Elf(ElfError),
    PmmAllocFailed,
    VmmCreateFailed,
    VmmMapFailed,
    VmmPinFailed,
    VmmPublishFailed,
    ProcessCreateFailed,
    DomainCreateFailed,
    ThreadCreateFailed,
    ThreadInitFailed,
    SchedulerEnqueueFailed,
}

/// Result of a committed, enqueued User Process load.
#[derive(Debug)]
pub struct LoadedUserProcess {
    pub process: ProcessId,
    pub domain: ManagedDomainId,
    pub thread: ThreadId,
    pub address_space: AddressSpaceHandle,
    pub entry_rip: u64,
    pub user_rsp: u64,
    pub boot_info_va: u64,
}

/// Parameters controlling user image loading and initial Ring 3 thread creation.
pub struct LoadUserParams<'a> {
    pub service_tag: u64,
    pub elf_bytes: &'a [u8],
    pub hhdm_offset: u64,
    pub kstack: KernelStackDescriptor,
    pub trampoline: unsafe extern "C" fn() -> !,
    pub user_enter: usize,
    pub priority: ThreadPriority,
    pub boot_info: UserBootInfo,
}

/// Performs complete pre-validation, staged allocation, W^X mapping, `Process`/
/// `Domain`/`Thread` creation, `ThreadManager::initialize_user_thread`, publication,
/// and `Scheduler::enqueue_ready`, with rollback on any failure.
#[allow(clippy::too_many_arguments)]
pub fn load_and_spawn_user_process(
    pmm: &mut PmmAllocator,
    vmm: &mut VmmManager,
    mem: &mut dyn PhysPageAccessor,
    tlb: &dyn HardwareTlb,
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    procs: &ProcessManager,
    threads: &ThreadManager,
    sched: &Scheduler,
    params: LoadUserParams<'_>,
) -> Result<LoadedUserProcess, LoadError> {
    // 1. Validate the entire ELF64 image BEFORE allocating any resource.
    let elf: ValidatedElf64 = validate_static_elf64(params.elf_bytes).map_err(LoadError::Elf)?;

    // 2. Create User AddressSpace.
    let as_handle = vmm
        .create_address_space(pmm, mem)
        .map_err(|_| LoadError::VmmCreateFailed)?;

    // Helper for rolling back AddressSpace on failure before Process commit.
    let rollback_as = |pmm: &mut PmmAllocator,
                       vmm: &mut VmmManager,
                       mem: &mut dyn PhysPageAccessor,
                       h: AddressSpaceHandle| {
        let _ = vmm.destroy(pmm, mem, h);
    };

    // 3. Allocate, populate (zero-filled BSS), and map all PT_LOAD segments with strict W^X.
    for &seg in elf.segments.iter().take(elf.segment_count) {
        let pages = seg.page_count();
        let extent: FrameExtentHandle = match pmm.allocate_frames(pages, 1) {
            Ok(e) => e,
            Err(_) => {
                rollback_as(pmm, vmm, mem, as_handle);
                return Err(LoadError::PmmAllocFailed);
            }
        };
        if params.hhdm_offset != 0 {
            let dst_base = (params.hhdm_offset.saturating_add(extent.start_phys())) as *mut u8;
            // SAFETY: Allocated PMM frames are uniquely owned and mapped in HHDM when hhdm_offset != 0.
            unsafe {
                core::ptr::write_bytes(dst_base, 0, (pages * PAGE_SIZE) as usize);
                if seg.file_size > 0 {
                    let seg_off = (seg.vaddr - seg.page_start) as usize;
                    core::ptr::copy_nonoverlapping(
                        params.elf_bytes.as_ptr().add(seg.file_offset),
                        dst_base.add(seg_off),
                        seg.file_size,
                    );
                }
            }
        }
        let vrange = match VirtRange::from_base_pages(seg.page_start, pages) {
            Ok(vr) => vr,
            Err(_) => {
                let _ =
                    pmm.reclaim_or_quarantine_preserving(extent, ReclamationEvidence::uncertain());
                rollback_as(pmm, vmm, mem, as_handle);
                return Err(LoadError::VmmMapFailed);
            }
        };
        let perms = MapPermissions {
            writable: seg.writable(),
            executable: seg.executable(),
            user: true,
        };
        if vmm
            .map_user_range(pmm, mem, tlb, &as_handle, vrange, &extent, 0, perms)
            .is_err()
        {
            let _ = pmm.reclaim_or_quarantine_preserving(extent, ReclamationEvidence::uncertain());
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::VmmMapFailed);
        }
    }

    // 4. Allocate and map User stack (RW+NX) and UserBootInfo (RO+NX).
    let ustack_ext = match pmm.allocate_frames(DEFAULT_USER_STACK_PAGES, 1) {
        Ok(e) => e,
        Err(_) => {
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::PmmAllocFailed);
        }
    };
    if params.hhdm_offset != 0 {
        let dst = (params.hhdm_offset.saturating_add(ustack_ext.start_phys())) as *mut u8;
        unsafe {
            core::ptr::write_bytes(dst, 0, (DEFAULT_USER_STACK_PAGES * PAGE_SIZE) as usize);
        }
    }
    let ustack_vr =
        match VirtRange::from_base_pages(DEFAULT_USER_STACK_BASE, DEFAULT_USER_STACK_PAGES) {
            Ok(vr) => vr,
            Err(_) => {
                let _ = pmm
                    .reclaim_or_quarantine_preserving(ustack_ext, ReclamationEvidence::uncertain());
                rollback_as(pmm, vmm, mem, as_handle);
                return Err(LoadError::VmmMapFailed);
            }
        };
    if vmm
        .map_user_range(
            pmm,
            mem,
            tlb,
            &as_handle,
            ustack_vr,
            &ustack_ext,
            0,
            MapPermissions {
                writable: true,
                executable: false,
                user: true,
            },
        )
        .is_err()
    {
        let _ = pmm.reclaim_or_quarantine_preserving(ustack_ext, ReclamationEvidence::uncertain());
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::VmmMapFailed);
    }

    let binfo_ext = match pmm.allocate_frames(1, 1) {
        Ok(e) => e,
        Err(_) => {
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::PmmAllocFailed);
        }
    };
    if params.hhdm_offset != 0 {
        let dst = (params.hhdm_offset.saturating_add(binfo_ext.start_phys())) as *mut u8;
        unsafe {
            core::ptr::write_bytes(dst, 0, PAGE_SIZE as usize);
            core::ptr::write(dst as *mut UserBootInfo, params.boot_info);
        }
    }
    let binfo_vr = match VirtRange::from_base_pages(DEFAULT_USER_BOOT_INFO_VA, 1) {
        Ok(vr) => vr,
        Err(_) => {
            let _ =
                pmm.reclaim_or_quarantine_preserving(binfo_ext, ReclamationEvidence::uncertain());
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::VmmMapFailed);
        }
    };
    if vmm
        .map_user_range(
            pmm,
            mem,
            tlb,
            &as_handle,
            binfo_vr,
            &binfo_ext,
            0,
            MapPermissions {
                writable: false,
                executable: false,
                user: true,
            },
        )
        .is_err()
    {
        let _ = pmm.reclaim_or_quarantine_preserving(binfo_ext, ReclamationEvidence::uncertain());
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::VmmMapFailed);
    }

    // 5. Create real Process and Domain.
    let proc_id = match procs.begin_create(params.service_tag) {
        Ok(p) => p,
        Err(_) => {
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::ProcessCreateFailed);
        }
    };
    if procs.initialize_process(proc_id).is_err() {
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::ProcessCreateFailed);
    }
    let proc_ref = ProcessRef {
        slot_idx: proc_id.slot_idx,
        generation: proc_id.generation,
    };
    let domain = match domains.create_domain(DomainKind::User, None) {
        Ok(d) => d,
        Err(_) => {
            let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::DomainCreateFailed);
        }
    };
    if procs.attach_domain(domains, proc_id, domain).is_err() {
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::DomainCreateFailed);
    }

    // 6. Pin AddressSpace for the User Thread, allocate & initialize via initialize_user_thread.
    let as_pin = match vmm.pin_for_thread(&as_handle) {
        Ok(p) => p,
        Err(_) => {
            let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::VmmPinFailed);
        }
    };
    let thread_id = match threads.allocate_thread(domains, domain, Some(proc_ref), params.priority)
    {
        Ok(t) => t,
        Err(_) => {
            let _ = vmm.unpin_for_thread(as_pin);
            let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
            rollback_as(pmm, vmm, mem, as_handle);
            return Err(LoadError::ThreadCreateFailed);
        }
    };
    let user_rsp = DEFAULT_USER_STACK_BASE + DEFAULT_USER_STACK_PAGES * PAGE_SIZE - 16;
    let init_frame = SyscallFrame {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        rbp: 0,
        rbx: 0,
        r10: 0,
        r9: 0,
        r8: 0,
        rdi: DEFAULT_USER_BOOT_INFO_VA,
        rsi: 0,
        rdx: 0,
        rax: 0,
        user_rip: elf.entry,
        user_cs: USER_CODE_SELECTOR as u64,
        user_rflags: 0x0202,
        user_rsp,
        user_ss: USER_DATA_SELECTOR as u64,
    };
    if let Err(err) = threads.initialize_user_thread(
        thread_id,
        params.kstack,
        params.trampoline,
        params.user_enter,
        init_frame,
        ThreadAddressSpace::User(as_pin),
    ) {
        if let ThreadAddressSpace::User(pin) = err.address_space {
            let _ = vmm.unpin_for_thread(pin);
        }
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::ThreadInitFailed);
    }

    // 7. Attach Thread to Process, publish AddressSpace, commit Process.
    if procs.attach_thread(threads, proc_id, thread_id).is_err() {
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::ThreadCreateFailed);
    }
    if vmm.publish(mem, &as_handle).is_err() {
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::VmmPublishFailed);
    }
    if procs
        .commit_process(domains, threads, sched, proc_id)
        .is_err()
    {
        let _ = procs.abort_creation(domains, threads, revocation, proc_id, false);
        rollback_as(pmm, vmm, mem, as_handle);
        return Err(LoadError::ProcessCreateFailed);
    }

    Ok(LoadedUserProcess {
        process: proc_id,
        domain,
        thread: thread_id,
        address_space: as_handle,
        entry_rip: elf.entry,
        user_rsp,
        boot_info_va: DEFAULT_USER_BOOT_INFO_VA,
    })
}
