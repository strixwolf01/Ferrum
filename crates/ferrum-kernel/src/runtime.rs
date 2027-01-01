// SPDX-License-Identifier: GPL-2.0-or-later

//! Freestanding Ring 0 runtime substrate (`WP-10`–`WP-14`):
//! - early serial diagnostics (`EARLY_COM1`), `emit_info`, `emit_fatal_and_halt`, `terminal_halt`;
//! - authoritative Ring 3 runtime managers (`DOMAINS`, `REVOCATION`, `COORD`, `IPC`, `COMPLETIONS`,
//!   `RECV_RECOVERY`, `PROCS`, `THREADS`, `SCHED`);
//! - unified lock-dropping user-copy helpers (`copy_user_bytes_in`, `copy_user_bytes_out`);
//! - shared `ring3_trampoline`, `allocate_user_fpu_state`, `stage_boot_module`,
//!   `write_user_boot_info`, `apply_switch_plan_and_switch`, and `handoff_to_scheduler`.
//!
//! Gated to `x86_64-unknown-none` + `feature = "kernel-image"` so host tests never compile
//! freestanding assembly or static hardware singletons.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::x86_64::context::ferrum_context_switch;
use crate::arch::x86_64::cpu_local::cpu_local_mut;
use crate::arch::x86_64::fpu::{FpuStateHandle, UserAdmissionCaps};
use crate::arch::x86_64::gdt_tss::set_runtime_tss_rsp0;
use crate::boot::{BootContract, MAX_BOOT_MODULES, published_contract};
use crate::cap::{RevocationAuthority, TransferCoordinator};
use crate::console::service::SystemInspectProvider;
use crate::console::{ConsoleCore, VolatileMmioSurface};
use crate::diag::buffer::{DIAG_BUFFER, EVENT_STAGE, LEVEL_INFO, NMI_EMERGENCY};
use crate::diag::serial::{COM1_PORT, Com1, X86PortIo};
use crate::domain::{DomainManager, ManagedDomainId};
use crate::init_state::INIT_STATE;
use crate::ipc::IpcManager;
use crate::irq::{ActiveIrqController, active_irq_controller};
use crate::loader::{LoadedUserProcess, MAX_USER_ELF_SIZE};
use crate::pmm::{FrameExtentHandle, KERNEL_PMM};
use crate::proc::{ProcessId, ProcessManager};
use crate::sched::{Scheduler, SwitchPlan};
use crate::sync::check_may_user_copy;
use crate::syscall::{
    _user_copy_bytes, DomainRecvRecoveryTable, ERR_INTERNAL, ERR_USER_COPY_FAULT, UserBootInfo,
    UserCompletionTable, map_vmm_err,
};
use crate::thread::{ThreadId, ThreadManager, ThreadState};
use crate::time::clock::MONOTONIC_CLOCK;
use crate::vmm::paging::{HardwareTlb, X86Tlb};
use crate::vmm::{HhdmPageAccessor, KERNEL_VMM};
use ferrum_abi::console::{
    SysAboutSnap, SysClockSnap, SysCpuSnap, SysInspectSnap, SysRamSnap, SysTasksSnap,
    SysThreadsSnap,
};

pub static SERIAL_READY: AtomicBool = AtomicBool::new(false);
pub static mut EARLY_COM1: Com1<X86PortIo> = Com1::new(X86PortIo, COM1_PORT);

/// Independent WP-15 Kernel Console Core (`Serial TX`, `Serial RX`, `GOP`, `Control`).
/// Panic, NMI, and `emit_fatal_and_halt` bypass this instance completely (`FNC-V-07`).
pub static CONSOLE_CORE: ConsoleCore<X86PortIo, VolatileMmioSurface> = ConsoleCore::new(
    X86PortIo,
    X86PortIo,
    COM1_PORT,
    VolatileMmioSurface::empty(),
);

pub static FB_VALIDATED: AtomicBool = AtomicBool::new(false);
pub static FB_BYTES: AtomicU64 = AtomicU64::new(0);
pub static FB_MAPPED_START: AtomicU64 = AtomicU64::new(0);
pub static FB_MAPPED_END: AtomicU64 = AtomicU64::new(0);

/// Checks whether the normalized boot cmdline contains an exact whitespace-delimited token.
pub fn cmdline_contains(contract: &BootContract, token: &[u8]) -> bool {
    let Some(cmd) = contract.cmdline.as_ref() else {
        return false;
    };
    cmd.as_bytes()
        .split(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        .any(|part| part == token)
}

/// Live Kernel read-only provider for WP-15 Shell commands and bounded self-tests.
/// Always called outside `CAP_DOMAIN`/`REVOCATION` locks.
pub struct KernelInspectProvider;

impl SystemInspectProvider for KernelInspectProvider {
    fn about_snap(&self, test_mode: bool) -> SysAboutSnap {
        let mut bl_name = [0u8; 16];
        let mut bl_ver = [0u8; 8];
        let (major, minor, pa_bits, features, name_len, ver_len) =
            if let Some(c) = published_contract() {
                let nb = c.bootloader.name.as_bytes();
                let nlen = nb.len().min(bl_name.len());
                bl_name[..nlen].copy_from_slice(&nb[..nlen]);
                let vb = c.bootloader.version.as_bytes();
                let vlen = vb.len().min(bl_ver.len());
                bl_ver[..vlen].copy_from_slice(&vb[..vlen]);
                (
                    c.version.major,
                    c.version.minor,
                    c.phys_addr_width.bits(),
                    c.features.bits() as u32,
                    nlen as u8,
                    vlen as u8,
                )
            } else {
                (0, 0, 0, 0, 0, 0)
            };
        SysAboutSnap {
            abi_version: ferrum_abi::syscall::ABI_VERSION_1,
            boot_contract_major: major,
            boot_contract_minor: minor,
            phys_addr_bits: pa_bits,
            test_mode: u8::from(test_mode),
            framebuffer_present: u8::from(FB_VALIDATED.load(Ordering::Acquire)),
            irq_controller: u8::from(active_irq_controller() == ActiveIrqController::Apic),
            boot_features: features,
            bootloader_name_len: name_len,
            bootloader_ver_len: ver_len,
            reserved: [0; 6],
            bootloader_name: bl_name,
            bootloader_ver: bl_ver,
        }
    }

    fn inspect_snap(&self) -> SysInspectSnap {
        let (total_frames, free_frames) = KERNEL_PMM
            .with_allocator(|pmm| {
                let s = pmm.stats();
                (s.total_admitted_frames, s.free_frames)
            })
            .unwrap_or((0, 0));
        SysInspectSnap {
            init_stage: INIT_STATE.current() as u32,
            irq_controller: u32::from(active_irq_controller() == ActiveIrqController::Apic),
            diag_ordinary_len: DIAG_BUFFER.ordinary_len() as u32,
            diag_overflowed: u8::from(DIAG_BUFFER.is_overflowed()),
            diag_fatal_present: u8::from(DIAG_BUFFER.fatal_record().is_some()),
            nmi_recorded: u8::from(NMI_EMERGENCY.committed_record().is_some()),
            fb_validated: u8::from(FB_VALIDATED.load(Ordering::Acquire)),
            active_channels: IPC.active_channel_count().unwrap_or(0),
            reserved: 0,
            total_admitted_frames: total_frames,
            free_frames,
            uptime_ns: MONOTONIC_CLOCK.now().as_nanos(),
        }
    }

    fn cpu_snap(&self) -> SysCpuSnap {
        let fpu = crate::arch::x86_64::fpu::FPU_CPU_STATE.snapshot_if_ready();
        let pa_bits = published_contract()
            .map(|c| c.phys_addr_width.bits() as u32)
            .unwrap_or(0);
        let (ready, save_mode, tier, amd, avx, avx2, xsave_sz, xcr0) = match fpu {
            Some(s) => (
                1u8,
                s.save_mode as u8,
                s.enabled_tier as u8,
                u8::from(s.needs_amd_fpu_ptr_clear),
                u8::from(s.has_avx_ready),
                u8::from(s.has_avx2_ready),
                s.xsave_area_size as u32,
                s.enabled_xcr0,
            ),
            None => (0, 0, 0, 0, 0, 0, 0, 0),
        };
        SysCpuSnap {
            fpu_ready: ready,
            save_mode,
            dispatch_tier: tier,
            needs_amd_clear: amd,
            has_avx_ready: avx,
            has_avx2_ready: avx2,
            nx_enabled: 1,
            wp_enabled: 1,
            xsave_area_size: xsave_sz,
            phys_addr_bits: pa_bits,
            enabled_xcr0: xcr0,
            tsc_hz: 0,
            invariant_tsc: u8::from(MONOTONIC_CLOCK.has_invariant_tsc()),
            reserved: [0; 7],
        }
    }

    fn ram_snap(&self) -> SysRamSnap {
        let pmm_stats = KERNEL_PMM.with_allocator(|pmm| pmm.stats()).ok();
        let vmm_stats = KERNEL_VMM.with_vmm(|vmm| vmm.stats()).ok();
        let fb_reserved_pages = if FB_VALIDATED.load(Ordering::Acquire) {
            FB_MAPPED_END
                .load(Ordering::Acquire)
                .saturating_sub(FB_MAPPED_START.load(Ordering::Acquire))
                / crate::vmm::PAGE_SIZE
        } else {
            0
        };
        SysRamSnap {
            total_admitted_frames: pmm_stats.map(|s| s.total_admitted_frames).unwrap_or(0),
            free_frames: pmm_stats.map(|s| s.free_frames).unwrap_or(0),
            allocated_frames: pmm_stats.map(|s| s.allocated_frames).unwrap_or(0),
            quarantined_frames: pmm_stats.map(|s| s.quarantined_frames).unwrap_or(0),
            free_extent_count: pmm_stats.map(|s| s.free_extent_count as u32).unwrap_or(0),
            active_extent_count: pmm_stats.map(|s| s.active_extent_count as u32).unwrap_or(0),
            kernel_pt_frames: vmm_stats
                .map(|s| s.kernel_pt_frame_count as u32)
                .unwrap_or(0),
            active_address_spaces: vmm_stats.map(|s| s.active_space_count as u32).unwrap_or(0),
            fb_reserved_pages,
            fb_bytes: FB_BYTES.load(Ordering::Acquire),
        }
    }

    fn threads_snap(&self) -> SysThreadsSnap {
        let ts = THREADS.summary().unwrap_or_default();
        let ss = SCHED.stats().unwrap_or_default();
        SysThreadsSnap {
            ready: ts.ready,
            running: ts.running,
            blocked: ts.blocked,
            exited: ts.exited,
            sched_active: u32::from(SCHED.is_active()),
            reserved: 0,
            context_switches: ss.context_switches,
            timer_preemptions: ss.timer_preemptions,
            idle_entries: ss.idle_entries,
        }
    }

    fn tasks_snap(&self) -> SysTasksSnap {
        let ps = PROCS.summary().unwrap_or_default();
        let ds = DOMAINS.summary().unwrap_or_default();
        SysTasksSnap {
            proc_ready: ps.ready,
            proc_exiting: ps.exiting,
            proc_exited: ps.exited,
            proc_quarantined: ps.quarantined,
            dom_active_user: ds.active_user,
            dom_active_kernel: ds.active_kernel,
            dom_closing: ds.closing_or_draining,
            dom_quarantined: ds.quarantined,
            active_channels: IPC.active_channel_count().unwrap_or(0),
            reserved: 0,
        }
    }

    fn clock_snap(&self) -> SysClockSnap {
        SysClockSnap {
            uptime_ns: MONOTONIC_CLOCK.now().as_nanos(),
            ticks: MONOTONIC_CLOCK.ticks(),
            ns_per_tick: MONOTONIC_CLOCK.ns_per_tick(),
            irq_controller: u32::from(active_irq_controller() == ActiveIrqController::Apic),
            invariant_tsc: u32::from(MONOTONIC_CLOCK.has_invariant_tsc()),
            reserved: 0,
        }
    }

    fn check_pmm_fb_exclusion(&self) -> (bool, u64, u64) {
        if !FB_VALIDATED.load(Ordering::Acquire) {
            // Headless mode: no framebuffer exists to overlap PMM Free.
            return (true, 0, 0);
        }
        let start = FB_MAPPED_START.load(Ordering::Acquire);
        let end = FB_MAPPED_END.load(Ordering::Acquire);
        let excluded = KERNEL_PMM
            .with_allocator(|pmm| pmm.range_is_excluded_from_free(start, end))
            .unwrap_or(false);
        let bytes = end.saturating_sub(start);
        let pages = bytes / crate::vmm::PAGE_SIZE;
        (excluded, pages, bytes)
    }

    fn check_clock_monotonic(&self) -> (bool, u64, u64) {
        let t0 = MONOTONIC_CLOCK.now().as_nanos();
        let t1 = MONOTONIC_CLOCK.now().as_nanos();
        (t1 >= t0, t0, t1)
    }

    fn check_fpu_ready(&self) -> (bool, u64, u64) {
        match crate::arch::x86_64::fpu::FPU_CPU_STATE.snapshot_if_ready() {
            Some(s) => (true, s.save_mode as u64, s.xsave_area_size as u64),
            None => (false, 0, 0),
        }
    }
}

pub static ACTIVE: AtomicBool = AtomicBool::new(false);
pub static PEER_DOM_SLOT: AtomicU64 = AtomicU64::new(0);
pub static PEER_DOM_GEN: AtomicU64 = AtomicU64::new(0);
pub static PROC_SLOT: AtomicU64 = AtomicU64::new(0);
pub static PROC_GEN: AtomicU64 = AtomicU64::new(0);
pub static USER_EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);

pub static DOMAINS: DomainManager = DomainManager::new();
pub static REVOCATION: RevocationAuthority = RevocationAuthority::new();
pub static COORD: TransferCoordinator = TransferCoordinator::new();
pub static IPC: IpcManager = IpcManager::new();
pub static COMPLETIONS: UserCompletionTable = UserCompletionTable::new();
pub static RECV_RECOVERY: DomainRecvRecoveryTable = DomainRecvRecoveryTable::new();
pub static PROCS: ProcessManager = ProcessManager::new();
pub static THREADS: ThreadManager = ThreadManager::new();
pub static SCHED: Scheduler = Scheduler::new();

pub fn init_early_serial() {
    // SAFETY: Single-core early boot (`IF=0`), initialize COM1 before publishing `SERIAL_READY`.
    unsafe {
        if (*core::ptr::addr_of_mut!(EARLY_COM1)).init() {
            SERIAL_READY.store(true, Ordering::Release);
        }
    }
}

pub fn terminal_halt() -> ! {
    loop {
        // SAFETY: Terminal halt with IF disabled; no higher subsystem resumes.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

pub fn emit_info(msg: &[u8]) {
    if let Some(rec) = DIAG_BUFFER.record_ordinary(LEVEL_INFO, EVENT_STAGE, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: `EARLY_COM1` is initialized before `SERIAL_READY` Release; `&Com1` performs
        // non-aliasing volatile port I/O on single-core BSP.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
}

pub fn emit_fatal_and_halt(event_id: u16, msg: &[u8]) -> ! {
    INIT_STATE.mark_failed();
    if let Some(rec) = DIAG_BUFFER.record_fatal(event_id, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: Best-effort bounded polling; `DIAG_BUFFER` fatal slot already committed.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
    terminal_halt();
}

pub fn format_u64_dec(mut v: u64, buf: &mut [u8]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    if v == 0 {
        buf[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 20];
    let mut n = 0;
    while v > 0 && n < tmp.len() {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    let out_len = n.min(buf.len());
    for i in 0..out_len {
        buf[i] = tmp[n - 1 - i];
    }
    out_len
}

pub fn push_bytes(buf: &mut [u8], pos: &mut usize, s: &[u8]) {
    let n = s.len().min(buf.len().saturating_sub(*pos));
    buf[*pos..*pos + n].copy_from_slice(&s[..n]);
    *pos += n;
}

/// Shared naked Ring 3 thread entry trampoline (`r12 = _user_thread_enter`, `r13 = frame_ptr`).
///
/// # Safety
/// May only be entered as the initial RIP of a freshly initialized Thread frame where
/// `r12` points to `_user_thread_enter` and `r13` points to a valid `SyscallFrame`.
#[unsafe(naked)]
pub unsafe extern "C" fn ring3_trampoline() -> ! {
    core::arch::naked_asm!("mov rdi, r13", "call r12", "cli", "hlt");
}

pub fn allocate_user_fpu_state(hhdm: u64, adm: UserAdmissionCaps) -> FpuStateHandle {
    let ext = KERNEL_PMM
        .with_allocator(|pmm| pmm.allocate_frames(1, 1))
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"fpu state alloc failed"));
    FpuStateHandle::from_extent(
        ext,
        hhdm,
        adm.state_size,
        adm.save_mode,
        adm.enabled_xcr0,
        adm.mxcsr_mask,
    )
    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"fpu state init failed"))
}

/// Copies a named BootModule into a PMM-owned Usable RAM extent while Limine's initial CR3
/// (which maps BootModule pages in HHDM) is still active.
pub fn stage_boot_module(
    contract: &BootContract,
    hhdm_offset: u64,
    suffix: &[u8],
    bare_name: &[u8],
    not_found_msg: &[u8],
) -> (FrameExtentHandle, usize) {
    let mut found = None;
    for i in 0..MAX_BOOT_MODULES {
        if let Some(m) = contract.modules.get(i) {
            let name = m.name.as_bytes();
            if name.ends_with(suffix) || name == bare_name {
                found = Some(m.phys_range);
                break;
            }
        }
    }
    let mod_range = found.unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, not_found_msg));
    let mod_len = mod_range.len() as usize;
    if mod_len == 0 || mod_len > MAX_USER_ELF_SIZE {
        emit_fatal_and_halt(EVENT_STAGE, b"boot module size invalid");
    }
    let pages = mod_range.len().div_ceil(4096);
    let ext = KERNEL_PMM
        .with_allocator(|pmm| pmm.allocate_frames(pages, 1))
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"boot module alloc failed"));
    let dst_va = hhdm_offset
        .checked_add(ext.start_phys())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"boot module dst overflow"));
    let src_va = hhdm_offset
        .checked_add(mod_range.start())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"boot module src overflow"));
    // SAFETY: Limine's active CR3 maps both BootModule `src_va` and PMM-owned `dst_va` in HHDM.
    unsafe {
        core::ptr::copy_nonoverlapping(src_va as *const u8, dst_va as *mut u8, mod_len);
    }
    (ext, mod_len)
}

/// Translates `loaded.boot_info_va` via the pinned User Address Space and writes `binfo`
/// through HHDM.
pub fn write_user_boot_info(
    loaded: &LoadedUserProcess,
    accessor: &HhdmPageAccessor,
    hhdm: u64,
    binfo: UserBootInfo,
) {
    let as_pin = KERNEL_VMM
        .with_vmm(|vmm| vmm.pin_for_thread(&loaded.address_space))
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"pin as for bootinfo failed"));
    let binfo_phys = KERNEL_VMM
        .with_vmm(|vmm| vmm.translate_software(accessor, as_pin.root_phys(), loaded.boot_info_va))
        .ok()
        .and_then(|r| r.ok())
        .map(|pte| pte.phys_addr())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"translate bootinfo failed"));
    let dst_va = hhdm
        .checked_add(binfo_phys)
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"bootinfo hhdm overflow"));
    // SAFETY: `binfo_phys` is a freshly allocated, 4 KiB-aligned UserBootInfo page mapped in HHDM.
    unsafe {
        core::ptr::write(dst_va as *mut UserBootInfo, binfo);
    }
    let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));
}

pub fn peer_domain() -> Option<ManagedDomainId> {
    let g = PEER_DOM_GEN.load(Ordering::Acquire) as u32;
    if g == 0 {
        None
    } else {
        Some(ManagedDomainId::from_raw(
            PEER_DOM_SLOT.load(Ordering::Acquire) as u16,
            g,
        ))
    }
}

pub fn active_process() -> ProcessId {
    ProcessId::from_raw(
        PROC_SLOT.load(Ordering::Acquire) as u16,
        PROC_GEN.load(Ordering::Acquire) as u32,
    )
}

/// Derives the currently executing Thread's caller context directly from `CpuLocal`
/// and `THREADS`, failing closed when no live managed Thread is scheduled.
pub fn current_caller_from_cpu_local() -> Option<(ManagedDomainId, ThreadId, ProcessId, u64)> {
    // SAFETY: Single-core BSP syscall/exception entry with `IF=0` and Kernel GS active.
    let local = unsafe { cpu_local_mut() };
    if local.current_thread_slot == u32::MAX || local.current_thread_gen == 0 {
        return None;
    }
    let tid = ThreadId::from_raw(local.current_thread_slot as u16, local.current_thread_gen);
    let (dom, proc_ref, user_cr3) = THREADS.thread_caller_info(tid).ok()?;
    let pid = proc_ref
        .map(|pr| ProcessId::from_raw(pr.slot_idx, pr.generation))
        .unwrap_or_else(active_process);
    Some((dom, tid, pid, user_cr3?))
}

/// Single audited lock-dropping user-copy funnel (`pin -> drop VMM lock -> copy -> unpin`).
pub fn copy_user_bytes(
    tid: ThreadId,
    user_cr3: u64,
    user_addr: u64,
    kernel_buf: *mut u8,
    len: usize,
    is_write_to_user: bool,
) -> Result<(), u64> {
    check_may_user_copy().map_err(|_| ERR_INTERNAL)?;
    let as_ref = THREADS
        .user_address_space_ref(tid)
        .map_err(|_| ERR_INTERNAL)?
        .ok_or(ERR_INTERNAL)?;
    if as_ref.root_phys != user_cr3 {
        return Err(ERR_INTERNAL);
    }
    let copy_pin = KERNEL_VMM
        .with_vmm(|vmm| vmm.pin_user_copy_range_by_ref(as_ref, user_addr, len, is_write_to_user))
        .map_err(|_| ERR_INTERNAL)?
        .map_err(map_vmm_err)?;
    let (dst, src) = if is_write_to_user {
        (user_addr as *mut u8, kernel_buf as *const u8)
    } else {
        (kernel_buf, user_addr as *const u8)
    };
    // SAFETY: User range is pinned in `copy_pin` with validated permissions; `_user_copy_bytes`
    // catches `#PF` within `[copy_pin.start(), copy_pin.end())` with no locks held.
    let fault = unsafe { _user_copy_bytes(dst, src, len, copy_pin.start(), copy_pin.end()) };
    let unpin_res = KERNEL_VMM
        .with_vmm(|vmm| vmm.unpin_user_copy_range(copy_pin))
        .map_err(|_| ERR_INTERNAL)?;
    if fault != 0 {
        return Err(ERR_USER_COPY_FAULT);
    }
    unpin_res.map_err(|_| ERR_INTERNAL)
}

/// Unified Scheduler switch application shared by Thread exit, Process exit,
/// contained User exceptions, blocking syscalls (`BlockSwitch`), and initial dispatch.
///
/// # Safety
/// Caller must ensure `IF=0`, no locks are held, and `plan` came directly from `SCHED`.
pub unsafe fn apply_switch_plan_and_switch(plan: SwitchPlan) {
    if crate::irq::interrupts_enabled() {
        emit_fatal_and_halt(EVENT_STAGE, b"switch with IF=1");
    }
    match plan.next_cr3 {
        Some(cr3) => {
            if cr3 == 0 || (cr3 & 0xFFF) != 0 {
                emit_fatal_and_halt(EVENT_STAGE, b"invalid user cr3 in plan");
            }
            X86Tlb.write_cr3(cr3);
        }
        None => match KERNEL_VMM.with_vmm(|vmm| vmm.deactivate_to_kernel(&X86Tlb)) {
            Ok(Ok(())) => {}
            _ => emit_fatal_and_halt(EVENT_STAGE, b"deactivate kernel cr3 failed"),
        },
    }
    // SAFETY: `IF=0`, all locks released, CR3 updated, captured class/pointers match `plan`.
    unsafe {
        crate::arch::x86_64::fpu::switch_fpu_state(
            plan.prev_class,
            plan.prev_fpu_ptr,
            plan.next_class,
            plan.next_fpu_ptr,
        );
    }
    set_runtime_tss_rsp0(plan.next_kernel_rsp);
    // SAFETY: Single-core BSP with `IF=0` and Kernel GS active.
    let local = unsafe { cpu_local_mut() };
    local.current_kernel_rsp = plan.next_kernel_rsp;
    match plan.next_thread {
        Some(tid) => {
            local.current_thread_slot = tid.slot_idx() as u32;
            local.current_thread_gen = tid.generation();
        }
        None => {
            local.current_thread_slot = u32::MAX;
            local.current_thread_gen = 0;
        }
    }
    // SAFETY: CR3, FP/SIMD state, TSS.rsp0, and CpuLocal now match the destination context.
    unsafe {
        ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
    }
}

/// Hands execution back to the Scheduler after a User Thread exits or faults.
pub fn handoff_to_scheduler(outgoing_state: ThreadState) -> ! {
    if crate::irq::interrupts_enabled() {
        emit_fatal_and_halt(EVENT_STAGE, b"handoff with IF=1");
    }
    let plan = SCHED
        .prepare_switch_plan(&THREADS, false, outgoing_state)
        .ok()
        .flatten()
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"sched handoff failed"));
    if plan.next_thread.is_none() {
        ACTIVE.store(false, Ordering::Release);
    } else if plan.next_cr3.is_some() {
        ACTIVE.store(true, Ordering::Release);
    }
    // SAFETY: Single-core handoff with `IF=0` and no locks held.
    unsafe {
        apply_switch_plan_and_switch(plan);
    }
    emit_fatal_and_halt(EVENT_STAGE, b"exited thread resumed");
}
