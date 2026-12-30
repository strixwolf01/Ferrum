// SPDX-License-Identifier: GPL-2.0-or-later

//! Staged static ELF64 loader connecting `validate_static_elf64` to the real
//! `VmmManager`, `PmmAllocator`, `ProcessManager`, `DomainManager`,
//! `ThreadManager::initialize_user_thread`, and `Scheduler` (`WP-10-DESIGN.md` §10).

use crate::arch::x86_64::fpu::FpuStateHandle;
use crate::arch::x86_64::gdt_tss::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::cap::RevocationAuthority;
use crate::domain::{DomainKind, DomainManager, ManagedDomainId};
use crate::pmm::{
    FrameExtentHandle, PmmAllocator, PmmError, PreservedReclaim, ReclamationEvidence,
};
use crate::proc::{ProcessId, ProcessManager};
use crate::sched::Scheduler;
use crate::syscall::{SyscallFrame, UserBootInfo};
use crate::thread::{
    KernelStackDescriptor, ProcessRef, ThreadAddressSpace, ThreadId, ThreadManager, ThreadPriority,
};
use crate::vmm::paging::{HardwareTlb, MapPermissions, PhysPageAccessor, VirtRange};
use crate::vmm::{AddressSpaceHandle, VmmManager};

use super::elf64::{
    ElfError, MAX_USER_LOAD_SEGMENTS, PAGE_SIZE, ValidatedElf64, validate_static_elf64,
};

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
    MissingFpuState,
    SchedulerEnqueueFailed,
}

/// Maximum number of `FrameExtentHandle`s a single loader transaction can allocate:
/// up to `MAX_USER_LOAD_SEGMENTS` (4) `PT_LOAD` segments + 1 user stack + 1 `UserBootInfo`
/// + 1 Thread `FpuStateHandle`.
pub const MAX_UNRESOLVED_EXTENTS: usize = MAX_USER_LOAD_SEGMENTS + 3;

/// Bounded, allocation-free record of cleanup failures observed during startup rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CleanupFailures {
    pub unpin_failed: bool,
    pub abort_failed: bool,
    pub destroy_failed: bool,
    pub extent_quarantined: bool,
    pub reclaim_failed: bool,
}

impl CleanupFailures {
    pub const fn any(self) -> bool {
        self.unpin_failed
            || self.abort_failed
            || self.destroy_failed
            || self.extent_quarantined
            || self.reclaim_failed
    }
}

/// Preserved move-only ownership state for a `FrameExtentHandle` whose rollback
/// reclamation did not finish with `PreservedReclaim::Freed`.
#[derive(Debug, PartialEq, Eq)]
pub enum UnresolvedExtent {
    /// Explicitly quarantined in PMM; handle retained for recovery/audit.
    Quarantined(FrameExtentHandle),
    /// Reclamation itself failed; state remains unresolved and handle is retained.
    ReclaimFailed {
        error: PmmError,
        handle: FrameExtentHandle,
    },
}

/// Compound startup failure preserving the primary error, any rollback cleanup
/// failures, the aborted `ProcessId` (when allocated), and all unresolved
/// move-only `AddressSpaceHandle` / `FrameExtentHandle` ownership tokens.
#[derive(Debug, PartialEq, Eq)]
pub struct LoadFailure {
    pub primary: LoadError,
    pub cleanup: CleanupFailures,
    pub process: Option<ProcessId>,
    pub unresolved_address_space: Option<AddressSpaceHandle>,
    pub unresolved_extents: [Option<UnresolvedExtent>; MAX_UNRESOLVED_EXTENTS],
    pub unresolved_extent_count: usize,
}

impl LoadFailure {
    const fn primary_only(primary: LoadError) -> Self {
        Self {
            primary,
            cleanup: CleanupFailures {
                unpin_failed: false,
                abort_failed: false,
                destroy_failed: false,
                extent_quarantined: false,
                reclaim_failed: false,
            },
            process: None,
            unresolved_address_space: None,
            unresolved_extents: [const { None }; MAX_UNRESOLVED_EXTENTS],
            unresolved_extent_count: 0,
        }
    }
}

/// Records a PMM reclaim outcome in the bounded loader rollback record.
/// Every non-Freed outcome is retained as a move-only UnresolvedExtent.
pub(crate) fn record_reclaim_result(
    pmm: &mut PmmAllocator,
    extent: FrameExtentHandle,
    cleanup: &mut CleanupFailures,
    unresolved: &mut [Option<UnresolvedExtent>; MAX_UNRESOLVED_EXTENTS],
    count: &mut usize,
) {
    if *count >= MAX_UNRESOLVED_EXTENTS {
        // The loader allocation bound makes this unreachable for one transaction.
        cleanup.extent_quarantined = true;
        return;
    }
    match pmm.reclaim_or_quarantine_preserving(extent, ReclamationEvidence::uncertain()) {
        PreservedReclaim::Freed => {}
        PreservedReclaim::Quarantined(handle) => {
            cleanup.extent_quarantined = true;
            unresolved[*count] = Some(UnresolvedExtent::Quarantined(handle));
            *count += 1;
        }
        PreservedReclaim::Failed(error, handle) => {
            cleanup.reclaim_failed = true;
            unresolved[*count] = Some(UnresolvedExtent::ReclaimFailed { error, handle });
            *count += 1;
        }
    }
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
    pub fpu_state: Option<FpuStateHandle>,
}

/// Performs complete pre-validation, staged allocation, W^X mapping, `Process`/
/// `Domain`/`Thread` creation, `ThreadManager::initialize_user_thread`, publication,
/// and `Scheduler::enqueue_ready`, enforcing the explicit [`FpuCpuState`] admission gate
/// (`D8`) with full rollback on any failure.
// Allocation-free `no_std`: `LoadFailure` retains bounded move-only handles inline (no `Box`).
#[allow(clippy::too_many_arguments, clippy::result_large_err)]
pub fn load_and_spawn_user_process_checked(
    pmm: &mut PmmAllocator,
    vmm: &mut VmmManager,
    mem: &mut dyn PhysPageAccessor,
    tlb: &dyn HardwareTlb,
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    procs: &ProcessManager,
    threads: &ThreadManager,
    sched: &Scheduler,
    fpu_cpu_state: &crate::arch::x86_64::fpu::FpuCpuState,
    params: LoadUserParams<'_>,
) -> Result<LoadedUserProcess, LoadFailure> {
    load_and_spawn_user_process_inner(
        pmm,
        vmm,
        mem,
        tlb,
        domains,
        revocation,
        procs,
        threads,
        sched,
        Some(fpu_cpu_state),
        params,
    )
}

/// Performs complete pre-validation, staged allocation, W^X mapping, `Process`/
/// `Domain`/`Thread` creation, `ThreadManager::initialize_user_thread`, publication,
/// and `Scheduler::enqueue_ready`, with rollback on any failure.
// Allocation-free `no_std`: `LoadFailure` retains bounded move-only handles inline (no `Box`).
#[allow(clippy::too_many_arguments, clippy::result_large_err)]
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
) -> Result<LoadedUserProcess, LoadFailure> {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    let fpu_cpu = Some(&crate::arch::x86_64::fpu::FPU_CPU_STATE);
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    let fpu_cpu: Option<&crate::arch::x86_64::fpu::FpuCpuState> = None;
    load_and_spawn_user_process_inner(
        pmm, vmm, mem, tlb, domains, revocation, procs, threads, sched, fpu_cpu, params,
    )
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
fn load_and_spawn_user_process_inner(
    pmm: &mut PmmAllocator,
    vmm: &mut VmmManager,
    mem: &mut dyn PhysPageAccessor,
    tlb: &dyn HardwareTlb,
    domains: &DomainManager,
    revocation: &RevocationAuthority,
    procs: &ProcessManager,
    threads: &ThreadManager,
    sched: &Scheduler,
    fpu_cpu_state: Option<&crate::arch::x86_64::fpu::FpuCpuState>,
    params: LoadUserParams<'_>,
) -> Result<LoadedUserProcess, LoadFailure> {
    // 1. Validate the D8 admission gate, entire ELF64 image, and owning FpuStateHandle
    //    BEFORE allocating any Process/Domain/AddressSpace/Thread resource.
    let adm_mode = match fpu_cpu_state {
        Some(fpu_cpu) => match crate::arch::x86_64::fpu::check_user_admission_from(fpu_cpu) {
            Ok(adm) => Some(adm.save_mode),
            Err(_) => {
                if let Some(fh) = params.fpu_state {
                    let ext = fh.scrub_and_into_extent();
                    let mut f = LoadFailure::primary_only(LoadError::MissingFpuState);
                    record_reclaim_result(
                        pmm,
                        ext,
                        &mut f.cleanup,
                        &mut f.unresolved_extents,
                        &mut f.unresolved_extent_count,
                    );
                    return Err(f);
                }
                return Err(LoadFailure::primary_only(LoadError::MissingFpuState));
            }
        },
        None => None,
    };
    let reclaim_fpu_into = |pmm: &mut PmmAllocator,
                            fh: FpuStateHandle,
                            cleanup: &mut CleanupFailures,
                            unresolved: &mut [Option<UnresolvedExtent>; MAX_UNRESOLVED_EXTENTS],
                            count: &mut usize| {
        let ext = fh.scrub_and_into_extent();
        record_reclaim_result(pmm, ext, cleanup, unresolved, count);
    };
    let mut fpu_opt = params.fpu_state;
    let elf: ValidatedElf64 = match validate_static_elf64(params.elf_bytes) {
        Ok(e) => e,
        Err(e) => {
            let mut f = LoadFailure::primary_only(LoadError::Elf(e));
            if let Some(fh) = fpu_opt.take() {
                reclaim_fpu_into(
                    pmm,
                    fh,
                    &mut f.cleanup,
                    &mut f.unresolved_extents,
                    &mut f.unresolved_extent_count,
                );
            }
            return Err(f);
        }
    };
    let Some(ref fh_check) = fpu_opt else {
        return Err(LoadFailure::primary_only(LoadError::MissingFpuState));
    };
    let expected_mode = adm_mode.unwrap_or_else(|| fh_check.save_mode());
    if fh_check.validate(expected_mode).is_err() {
        let mut f = LoadFailure::primary_only(LoadError::MissingFpuState);
        if let Some(fh) = fpu_opt.take() {
            reclaim_fpu_into(
                pmm,
                fh,
                &mut f.cleanup,
                &mut f.unresolved_extents,
                &mut f.unresolved_extent_count,
            );
        }
        return Err(f);
    }

    // 2. Create User AddressSpace.
    let as_handle = match vmm.create_address_space(pmm, mem) {
        Ok(h) => h,
        Err(_) => {
            let mut f = LoadFailure::primary_only(LoadError::VmmCreateFailed);
            if let Some(fh) = fpu_opt.take() {
                reclaim_fpu_into(
                    pmm,
                    fh,
                    &mut f.cleanup,
                    &mut f.unresolved_extents,
                    &mut f.unresolved_extent_count,
                );
            }
            return Err(f);
        }
    };

    // Helper for rolling back AddressSpace (and optional Process) without masking cleanup errors
    // or dropping unresolved move-only ownership handles (including `FpuStateHandle`).
    let fail_ext = |pmm: &mut PmmAllocator,
                    vmm: &mut VmmManager,
                    mem: &mut dyn PhysPageAccessor,
                    h: AddressSpaceHandle,
                    primary: LoadError,
                    process: Option<ProcessId>,
                    mut cleanup: CleanupFailures,
                    mut unresolved_extents: [Option<UnresolvedExtent>; MAX_UNRESOLVED_EXTENTS],
                    mut unresolved_extent_count: usize,
                    fpu_leftover: Option<FpuStateHandle>|
     -> LoadFailure {
        if let Some(fh) = fpu_leftover {
            reclaim_fpu_into(
                pmm,
                fh,
                &mut cleanup,
                &mut unresolved_extents,
                &mut unresolved_extent_count,
            );
        }
        if let Some(pid) = process {
            match procs.abort_creation(domains, threads, revocation, pid, false) {
                Ok(outcome) => {
                    let report = match outcome {
                        crate::proc::ProcessRollbackOutcome::RolledBack(r)
                        | crate::proc::ProcessRollbackOutcome::Quarantined(r) => r,
                    };
                    for rec in report.reclaimed_threads.into_iter().flatten() {
                        if let ThreadAddressSpace::User(pin) = rec.address_space
                            && vmm.unpin_for_thread(pin).is_err()
                        {
                            cleanup.unpin_failed = true;
                        }
                        if let Some(fh) = rec.fpu_state {
                            reclaim_fpu_into(
                                pmm,
                                fh,
                                &mut cleanup,
                                &mut unresolved_extents,
                                &mut unresolved_extent_count,
                            );
                        }
                    }
                }
                Err(_) => {
                    cleanup.abort_failed = true;
                }
            }
        }
        let unresolved_address_space = match vmm.destroy_preserving(pmm, mem, h) {
            Ok(()) => None,
            Err((_e, h_back)) => {
                cleanup.destroy_failed = true;
                Some(h_back)
            }
        };
        LoadFailure {
            primary,
            cleanup,
            process,
            unresolved_address_space,
            unresolved_extents,
            unresolved_extent_count,
        }
    };
    let fail = |pmm: &mut PmmAllocator,
                vmm: &mut VmmManager,
                mem: &mut dyn PhysPageAccessor,
                h: AddressSpaceHandle,
                primary: LoadError,
                process: Option<ProcessId>,
                cleanup: CleanupFailures,
                fpu_leftover: Option<FpuStateHandle>|
     -> LoadFailure {
        fail_ext(
            pmm,
            vmm,
            mem,
            h,
            primary,
            process,
            cleanup,
            [const { None }; MAX_UNRESOLVED_EXTENTS],
            0,
            fpu_leftover,
        )
    };

    let fail_with_reclaim = |pmm: &mut PmmAllocator,
                             vmm: &mut VmmManager,
                             mem: &mut dyn PhysPageAccessor,
                             h: AddressSpaceHandle,
                             ext: FrameExtentHandle,
                             primary: LoadError,
                             fpu_leftover: Option<FpuStateHandle>|
     -> LoadFailure {
        let mut cleanup = CleanupFailures::default();
        let mut unresolved = [const { None }; MAX_UNRESOLVED_EXTENTS];
        let mut count = 0usize;
        record_reclaim_result(pmm, ext, &mut cleanup, &mut unresolved, &mut count);
        fail_ext(
            pmm,
            vmm,
            mem,
            h,
            primary,
            None,
            cleanup,
            unresolved,
            count,
            fpu_leftover,
        )
    };

    // 3. Allocate, populate (zero-filled BSS), and map all PT_LOAD segments with strict W^X.
    for &seg in elf.segments.iter().take(elf.segment_count) {
        let pages = seg.page_count();
        let extent: FrameExtentHandle = match pmm.allocate_frames(pages, 1) {
            Ok(e) => e,
            Err(_) => {
                return Err(fail(
                    pmm,
                    vmm,
                    mem,
                    as_handle,
                    LoadError::PmmAllocFailed,
                    None,
                    CleanupFailures::default(),
                    fpu_opt.take(),
                ));
            }
        };
        if params.hhdm_offset != 0 {
            let Some(dst_addr) = params.hhdm_offset.checked_add(extent.start_phys()) else {
                return Err(fail_with_reclaim(
                    pmm,
                    vmm,
                    mem,
                    as_handle,
                    extent,
                    LoadError::VmmMapFailed,
                    fpu_opt.take(),
                ));
            };
            let dst_base = dst_addr as *mut u8;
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
                return Err(fail_with_reclaim(
                    pmm,
                    vmm,
                    mem,
                    as_handle,
                    extent,
                    LoadError::VmmMapFailed,
                    fpu_opt.take(),
                ));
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
            return Err(fail_with_reclaim(
                pmm,
                vmm,
                mem,
                as_handle,
                extent,
                LoadError::VmmMapFailed,
                fpu_opt.take(),
            ));
        }
    }

    // 4. Allocate and map User stack (RW+NX) and UserBootInfo (RO+NX).
    let ustack_ext = match pmm.allocate_frames(DEFAULT_USER_STACK_PAGES, 1) {
        Ok(e) => e,
        Err(_) => {
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::PmmAllocFailed,
                None,
                CleanupFailures::default(),
                fpu_opt.take(),
            ));
        }
    };
    if params.hhdm_offset != 0 {
        let Some(dst_addr) = params.hhdm_offset.checked_add(ustack_ext.start_phys()) else {
            return Err(fail_with_reclaim(
                pmm,
                vmm,
                mem,
                as_handle,
                ustack_ext,
                LoadError::VmmMapFailed,
                fpu_opt.take(),
            ));
        };
        let dst = dst_addr as *mut u8;
        // SAFETY: `ustack_ext` is exclusively owned and HHDM-mapped when `hhdm_offset != 0`.
        unsafe {
            core::ptr::write_bytes(dst, 0, (DEFAULT_USER_STACK_PAGES * PAGE_SIZE) as usize);
        }
    }
    let ustack_vr =
        match VirtRange::from_base_pages(DEFAULT_USER_STACK_BASE, DEFAULT_USER_STACK_PAGES) {
            Ok(vr) => vr,
            Err(_) => {
                return Err(fail_with_reclaim(
                    pmm,
                    vmm,
                    mem,
                    as_handle,
                    ustack_ext,
                    LoadError::VmmMapFailed,
                    fpu_opt.take(),
                ));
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
        return Err(fail_with_reclaim(
            pmm,
            vmm,
            mem,
            as_handle,
            ustack_ext,
            LoadError::VmmMapFailed,
            fpu_opt.take(),
        ));
    }

    let binfo_ext = match pmm.allocate_frames(1, 1) {
        Ok(e) => e,
        Err(_) => {
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::PmmAllocFailed,
                None,
                CleanupFailures::default(),
                fpu_opt.take(),
            ));
        }
    };
    if params.hhdm_offset != 0 {
        let Some(dst_addr) = params.hhdm_offset.checked_add(binfo_ext.start_phys()) else {
            return Err(fail_with_reclaim(
                pmm,
                vmm,
                mem,
                as_handle,
                binfo_ext,
                LoadError::VmmMapFailed,
                fpu_opt.take(),
            ));
        };
        let dst = dst_addr as *mut u8;
        // SAFETY: `binfo_ext` is exclusively owned, 4 KiB page-aligned, and HHDM-mapped when `hhdm_offset != 0`.
        unsafe {
            core::ptr::write_bytes(dst, 0, PAGE_SIZE as usize);
            core::ptr::write(dst as *mut UserBootInfo, params.boot_info);
        }
    }
    let binfo_vr = match VirtRange::from_base_pages(DEFAULT_USER_BOOT_INFO_VA, 1) {
        Ok(vr) => vr,
        Err(_) => {
            return Err(fail_with_reclaim(
                pmm,
                vmm,
                mem,
                as_handle,
                binfo_ext,
                LoadError::VmmMapFailed,
                fpu_opt.take(),
            ));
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
        return Err(fail_with_reclaim(
            pmm,
            vmm,
            mem,
            as_handle,
            binfo_ext,
            LoadError::VmmMapFailed,
            fpu_opt.take(),
        ));
    }

    // 5. Create real Process and Domain.
    let proc_id = match procs.begin_create(params.service_tag) {
        Ok(p) => p,
        Err(_) => {
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::ProcessCreateFailed,
                None,
                CleanupFailures::default(),
                fpu_opt.take(),
            ));
        }
    };
    if procs.initialize_process(proc_id).is_err() {
        return Err(fail(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::ProcessCreateFailed,
            Some(proc_id),
            CleanupFailures::default(),
            fpu_opt.take(),
        ));
    }
    let proc_ref = ProcessRef {
        slot_idx: proc_id.slot_idx,
        generation: proc_id.generation,
    };
    let domain = match domains.create_domain(DomainKind::User, None) {
        Ok(d) => d,
        Err(_) => {
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::DomainCreateFailed,
                Some(proc_id),
                CleanupFailures::default(),
                fpu_opt.take(),
            ));
        }
    };
    if procs.attach_domain(domains, proc_id, domain).is_err() {
        let mut cleanup = CleanupFailures::default();
        match domains.drain_and_close(revocation, domain) {
            Ok(crate::domain::DomainState::Closed) => {
                if domains.retire_closed_domain(domain).is_err() {
                    cleanup.abort_failed = true;
                }
            }
            _ => {
                cleanup.abort_failed = true;
            }
        }
        return Err(fail(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::DomainCreateFailed,
            Some(proc_id),
            cleanup,
            fpu_opt.take(),
        ));
    }

    // 6. Publish AddressSpace, then pin it for the User Thread and initialize_user_thread.
    if vmm.publish(mem, &as_handle).is_err() {
        return Err(fail(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::VmmPublishFailed,
            Some(proc_id),
            CleanupFailures::default(),
            fpu_opt.take(),
        ));
    }
    let as_pin = match vmm.pin_for_thread(&as_handle) {
        Ok(p) => p,
        Err(_) => {
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::VmmPinFailed,
                Some(proc_id),
                CleanupFailures::default(),
                fpu_opt.take(),
            ));
        }
    };
    let thread_id = match threads.allocate_thread(domains, domain, Some(proc_ref), params.priority)
    {
        Ok(t) => t,
        Err(_) => {
            let mut cleanup = CleanupFailures::default();
            if vmm.unpin_for_thread(as_pin).is_err() {
                cleanup.unpin_failed = true;
            }
            return Err(fail(
                pmm,
                vmm,
                mem,
                as_handle,
                LoadError::ThreadCreateFailed,
                Some(proc_id),
                cleanup,
                fpu_opt.take(),
            ));
        }
    };
    // D1: System V AMD64 ABI requires `RSP % 16 == 8` at entry to `extern "C" fn _start`
    // (because `IRETQ` does not push a return address).
    let user_rsp = DEFAULT_USER_STACK_BASE + DEFAULT_USER_STACK_PAGES * PAGE_SIZE - 8;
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
        fpu_opt.take(),
    ) {
        let mut cleanup = CleanupFailures::default();
        if let ThreadAddressSpace::User(pin) = err.address_space
            && vmm.unpin_for_thread(pin).is_err()
        {
            cleanup.unpin_failed = true;
        }
        let mut unresolved = [const { None }; MAX_UNRESOLVED_EXTENTS];
        let mut count = 0usize;
        if let Some(fh) = err.fpu_state {
            reclaim_fpu_into(pmm, fh, &mut cleanup, &mut unresolved, &mut count);
        }
        if threads.abort_uncommitted(thread_id).is_err() {
            cleanup.abort_failed = true;
        }
        return Err(fail_ext(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::ThreadInitFailed,
            Some(proc_id),
            cleanup,
            unresolved,
            count,
            None,
        ));
    }

    // 7. Attach Thread to Process and commit Process.
    if procs.attach_thread(threads, proc_id, thread_id).is_err() {
        let mut cleanup = CleanupFailures::default();
        let mut unresolved = [const { None }; MAX_UNRESOLVED_EXTENTS];
        let mut count = 0usize;
        match threads.abort_uncommitted(thread_id) {
            Ok(rec) => {
                if let ThreadAddressSpace::User(pin) = rec.address_space
                    && vmm.unpin_for_thread(pin).is_err()
                {
                    cleanup.unpin_failed = true;
                }
                if let Some(fh) = rec.fpu_state {
                    reclaim_fpu_into(pmm, fh, &mut cleanup, &mut unresolved, &mut count);
                }
            }
            Err(_) => {
                cleanup.abort_failed = true;
            }
        }
        return Err(fail_ext(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::ThreadCreateFailed,
            Some(proc_id),
            cleanup,
            unresolved,
            count,
            None,
        ));
    }
    if procs
        .commit_process(domains, threads, sched, proc_id)
        .is_err()
    {
        return Err(fail(
            pmm,
            vmm,
            mem,
            as_handle,
            LoadError::ProcessCreateFailed,
            Some(proc_id),
            CleanupFailures::default(),
            None,
        ));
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
