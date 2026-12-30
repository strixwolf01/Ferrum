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
use crate::boot::{BootContract, MAX_BOOT_MODULES};
use crate::cap::{RevocationAuthority, TransferCoordinator};
use crate::diag::buffer::{DIAG_BUFFER, EVENT_STAGE, LEVEL_INFO};
use crate::diag::serial::{COM1_PORT, Com1, X86PortIo};
use crate::domain::{DomainManager, ManagedDomainId};
use crate::init_state::INIT_STATE;
use crate::ipc::IpcManager;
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
use crate::vmm::paging::{HardwareTlb, X86Tlb};
use crate::vmm::{HhdmPageAccessor, KERNEL_VMM};

pub static SERIAL_READY: AtomicBool = AtomicBool::new(false);
pub static mut EARLY_COM1: Com1<X86PortIo> = Com1::new(X86PortIo, COM1_PORT);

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
