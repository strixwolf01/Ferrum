// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]

//! Freestanding x86_64 Kernel image.
//!
//! The entry stub is intentionally terminal until the WP-02 exception and
//! architecture initialization stages are implemented.

// Temporary crate-wide safety constraint: because this guard lives at the
// Kernel binary crate root, it currently forbids global `x87`/`sse*`/`avx*`
// target features across the entire crate, not merely early-boot code.
// Ferrum's long-term policy is to maximize supported CPU capabilities safely
// (see Documentation/architecture/docs/IMPLEMENTATION-PLAN.md, Section 2):
// lifting this restriction requires isolating feature-dependent code behind
// reviewed dispatch boundaries (e.g. function-level target features or
// separately compiled modules), runtime CPUID discovery, and initialized
// architectural state (control registers, XSAVE/XCR0, save/restore, and
// exception semantics).
// Note: on rustc 1.100.1 for x86_64-unknown-none, `mmx` is an LLVM codegen
// feature only (not exposed in rustc `target_feature` cfg, and
// `-C target-feature=-mmx` is deprecated/phased out per rust-lang/rust#162235),
// so it cannot be guarded via `cfg(target_feature = "mmx")` here.
#[cfg(any(
    target_feature = "x87",
    target_feature = "sse",
    target_feature = "sse2",
    target_feature = "sse3",
    target_feature = "ssse3",
    target_feature = "sse4.1",
    target_feature = "sse4.2",
    target_feature = "avx",
    target_feature = "avx2",
    target_feature = "avx512f",
))]
compile_error!(
    "Ferrum Kernel crate currently forbids global x87/SSE/AVX target features until runtime dispatch and FP/SIMD state initialization are designed"
);

#[cfg(not(all(
    target_arch = "x86_64",
    target_pointer_width = "64",
    target_os = "none"
)))]
compile_error!("Ferrum Kernel image requires the x86_64-unknown-none target");

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use ferrum_kernel::diag::buffer::{
    DIAG_BUFFER, EVENT_EXCEPTION, EVENT_PANIC, EVENT_STAGE, LEVEL_INFO, NMI_EMERGENCY,
};
use ferrum_kernel::diag::serial::{COM1_PORT, Com1, X86PortIo};
use ferrum_kernel::init_state::{INIT_STATE, InitState};
use ferrum_kernel::irq::deferred::{DEFERRED_QUEUE, DeferredKind, DeferredWorkItem};
use ferrum_kernel::irq::pic::{DualPic, X86PicIo};
use ferrum_kernel::irq::storm::{STORM_DETECTOR, StormAction};
use ferrum_kernel::irq::{IrqSource, VECTOR_TABLE, VectorTable};
use ferrum_kernel::pmm::KERNEL_PMM;
use ferrum_kernel::time::clock::{MONOTONIC_CLOCK, MonotonicInstant};
use ferrum_kernel::time::pit::{PIT_DEFAULT_HZ, PitTimer, X86PitIo};
use ferrum_kernel::vmm::fault::{PageFaultClass, classify_page_fault, read_cr2};
use ferrum_kernel::vmm::paging::X86Tlb;
use ferrum_kernel::vmm::{HhdmPageAccessor, KERNEL_VMM, KernelLayoutInfo, VirtRange};

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));
core::arch::global_asm!(include_str!("../arch/x86_64/exceptions.S"));
core::arch::global_asm!(include_str!("../syscall/syscall.S"));

unsafe extern "C" {
    fn _syscall_entry();
    fn _user_thread_enter(frame: *const ferrum_kernel::syscall::SyscallFrame) -> !;
}

static SERIAL_READY: AtomicBool = AtomicBool::new(false);
static mut EARLY_COM1: Com1<X86PortIo> = Com1::new(X86PortIo, COM1_PORT);
static mut EARLY_PIC: DualPic<X86PicIo> = DualPic::new(X86PicIo);
static EARLY_PIT: PitTimer<X86PitIo> = PitTimer::new(X86PitIo);

fn terminal_halt() -> ! {
    loop {
        // SAFETY: Terminal halt with IF disabled; no higher subsystem is active.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

fn emit_info(msg: &[u8]) {
    if let Some(rec) = DIAG_BUFFER.record_ordinary(LEVEL_INFO, EVENT_STAGE, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: Single-core boot (`IF=0`), `EARLY_COM1` initialized before `SERIAL_READY`.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
}

#[cfg(any(
    feature = "test-wp10-user",
    feature = "test-wp13-fpu",
    not(any(
        feature = "test-fault-ud2",
        feature = "test-fault-gp",
        feature = "test-fault-df",
        feature = "test-wp03-queue-overflow",
        feature = "test-wp03-storm",
        feature = "test-wp03-timer-fail",
        feature = "test-wp04-pmm",
        feature = "test-wp05-vmm",
        feature = "test-wp05-pf",
        feature = "test-wp05-nx",
        feature = "test-wp05-ro-write",
        feature = "test-wp06-sync",
        feature = "test-wp07-cap",
        feature = "test-wp08-sched",
        feature = "test-wp09-ipc",
    ))
))]
fn emit_fpu_status(snap: &ferrum_kernel::arch::x86_64::fpu::FpuReadySnapshot) {
    use ferrum_kernel::arch::x86_64::fpu::{DispatchTier, SaveMode};
    let mode_s: &[u8] = match snap.save_mode {
        SaveMode::None => b"None",
        SaveMode::Fxsave => b"Fxsave",
        SaveMode::Xsave => b"Xsave",
        SaveMode::Xsaveopt => b"Xsaveopt",
    };
    let tier_s: &[u8] = match snap.enabled_tier {
        DispatchTier::Baseline => b"Baseline",
        DispatchTier::Sse2 => b"Sse2",
        DispatchTier::Sse42 => b"Sse42",
        DispatchTier::Avx2 => b"Avx2",
    };
    let mut msg = [0u8; 96];
    let mut pos = 0usize;
    let push = |buf: &mut [u8], pos: &mut usize, s: &[u8]| {
        let n = s.len().min(buf.len().saturating_sub(*pos));
        buf[*pos..*pos + n].copy_from_slice(&s[..n]);
        *pos += n;
    };
    push(&mut msg, &mut pos, b"FpuReady mode=");
    push(&mut msg, &mut pos, mode_s);
    push(&mut msg, &mut pos, b" tier=");
    push(&mut msg, &mut pos, tier_s);
    push(&mut msg, &mut pos, b" xcr0=");
    pos += format_u64_dec(snap.enabled_xcr0, &mut msg[pos..]);
    push(&mut msg, &mut pos, b" sz=");
    pos += format_u64_dec(snap.xsave_area_size as u64, &mut msg[pos..]);
    push(&mut msg, &mut pos, b" amd=");
    push(
        &mut msg,
        &mut pos,
        if snap.needs_amd_fpu_ptr_clear {
            b"1"
        } else {
            b"0"
        },
    );
    push(&mut msg, &mut pos, b" avx=");
    push(
        &mut msg,
        &mut pos,
        if snap.has_avx_ready { b"1" } else { b"0" },
    );
    push(&mut msg, &mut pos, b" avx2=");
    push(
        &mut msg,
        &mut pos,
        if snap.has_avx2_ready { b"1" } else { b"0" },
    );
    emit_info(&msg[..pos]);
}

#[cfg(any(
    feature = "test-wp10-user",
    feature = "test-wp13-fpu",
    not(any(
        feature = "test-fault-ud2",
        feature = "test-fault-gp",
        feature = "test-fault-df",
        feature = "test-wp03-queue-overflow",
        feature = "test-wp03-storm",
        feature = "test-wp03-timer-fail",
        feature = "test-wp04-pmm",
        feature = "test-wp05-vmm",
        feature = "test-wp05-pf",
        feature = "test-wp05-nx",
        feature = "test-wp05-ro-write",
        feature = "test-wp06-sync",
        feature = "test-wp07-cap",
        feature = "test-wp08-sched",
        feature = "test-wp09-ipc",
    ))
))]
fn allocate_user_fpu_state(
    hhdm: u64,
    adm: ferrum_kernel::arch::x86_64::fpu::UserAdmissionCaps,
) -> ferrum_kernel::arch::x86_64::fpu::FpuStateHandle {
    let ext = KERNEL_PMM
        .with_allocator(|pmm| pmm.allocate_frames(1, 1))
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"fpu state alloc failed"));
    ferrum_kernel::arch::x86_64::fpu::FpuStateHandle::from_extent(
        ext,
        hhdm,
        adm.state_size,
        adm.save_mode,
        adm.enabled_xcr0,
        adm.mxcsr_mask,
    )
    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"fpu state init failed"))
}

fn emit_fatal_and_halt(event_id: u16, msg: &[u8]) -> ! {
    INIT_STATE.mark_failed();
    if let Some(rec) = DIAG_BUFFER.record_fatal(event_id, msg)
        && SERIAL_READY.load(Ordering::Acquire)
    {
        // SAFETY: Best-effort bounded polling; `DIAG_BUFFER` slot 63 already committed.
        unsafe {
            let _ = (*core::ptr::addr_of!(EARLY_COM1)).write_record(&rec);
        }
    }
    #[allow(unreachable_code)]
    terminal_halt();
}

/// Shared WP-10 Userspace runtime state compiled into the normal Kernel image.
mod user_runtime {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
    use ferrum_kernel::arch::x86_64::cpu_local::cpu_local_mut;
    use ferrum_kernel::arch::x86_64::gdt_tss::set_runtime_tss_rsp0;
    use ferrum_kernel::cap::{RevocationAuthority, TransferCoordinator};
    use ferrum_kernel::domain::{DomainManager, ManagedDomainId};
    use ferrum_kernel::ipc::IpcManager;
    use ferrum_kernel::proc::{ProcessId, ProcessManager};
    use ferrum_kernel::sched::{Scheduler, SwitchPlan};
    use ferrum_kernel::syscall::{DomainRecvRecoveryTable, UserCompletionTable};
    use ferrum_kernel::thread::{ThreadId, ThreadManager, ThreadState};
    use ferrum_kernel::vmm::paging::{HardwareTlb, X86Tlb};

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
        let local = cpu_local_mut();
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

    /// Unified Scheduler switch application shared by Thread exit, Process exit,
    /// contained User exceptions, blocking syscalls (`BlockSwitch`), and initial dispatch.
    ///
    /// Applies:
    /// 1. Destination `CR3` (User root when `Some(cr3)` after alignment check, else Kernel CR3
    ///    via `deactivate_to_kernel`, failing closed on any error).
    /// 2. Single shared eager FP/SIMD switch helper (`switch_fpu_state`, `WP-13 §8`).
    /// 3. `TSS.rsp0` and `CpuLocal.current_kernel_rsp` (always updated, cleared to `0` when idle).
    /// 4. `CpuLocal.current_thread_slot` / `current_thread_gen` (`u32::MAX`/`0` when idle).
    /// 5. `ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp)`.
    ///
    /// # Safety
    /// Caller must ensure `IF=0`, no locks are held, and `plan` came directly from `SCHED`.
    pub unsafe fn apply_switch_plan_and_switch(plan: SwitchPlan) {
        if ferrum_kernel::irq::interrupts_enabled() {
            super::emit_fatal_and_halt(super::EVENT_STAGE, b"switch with IF=1");
        }
        match plan.next_cr3 {
            Some(cr3) => {
                if cr3 == 0 || (cr3 & 0xFFF) != 0 {
                    super::emit_fatal_and_halt(super::EVENT_STAGE, b"invalid user cr3 in plan");
                }
                X86Tlb.write_cr3(cr3);
            }
            None => match super::KERNEL_VMM.with_vmm(|vmm| vmm.deactivate_to_kernel(&X86Tlb)) {
                Ok(Ok(())) => {}
                _ => {
                    super::emit_fatal_and_halt(super::EVENT_STAGE, b"deactivate kernel cr3 failed")
                }
            },
        }
        // SAFETY: `IF=0`, all locks released, CR3 updated, captured class/pointers match `plan`.
        unsafe {
            ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                plan.prev_class,
                plan.prev_fpu_ptr,
                plan.next_class,
                plan.next_fpu_ptr,
            );
        }
        set_runtime_tss_rsp0(plan.next_kernel_rsp);
        let local = cpu_local_mut();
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
    /// Keeps `ACTIVE` true when another User Thread is selected by the Scheduler.
    pub fn handoff_to_scheduler(outgoing_state: ThreadState) -> ! {
        if ferrum_kernel::irq::interrupts_enabled() {
            super::emit_fatal_and_halt(super::EVENT_STAGE, b"handoff with IF=1");
        }
        let plan = SCHED
            .prepare_switch_plan(&THREADS, false, outgoing_state)
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                super::emit_fatal_and_halt(super::EVENT_STAGE, b"sched handoff failed")
            });
        if plan.next_thread.is_none() {
            ACTIVE.store(false, Ordering::Release);
        } else if plan.next_cr3.is_some() {
            ACTIVE.store(true, Ordering::Release);
        }
        // SAFETY: Single-core handoff with no locks held.
        unsafe {
            apply_switch_plan_and_switch(plan);
        }
        super::emit_fatal_and_halt(super::EVENT_STAGE, b"exited thread resumed");
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_exception_dispatch(
    frame: &mut ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> u64 {
    use ferrum_kernel::syscall::{ExceptionDisposition, classify_exception_mode};
    use ferrum_kernel::thread::ThreadState;

    let recovered = if frame.vector == 14 {
        let cr2 = read_cr2();
        ferrum_kernel::syscall::try_recover_user_copy_pf(frame, cr2)
    } else {
        false
    };
    match classify_exception_mode(frame.cs, frame.vector, frame.error_code, recovered) {
        ExceptionDisposition::RecoverUserCopy => 1,
        ExceptionDisposition::TerminateUser { vector, error_code } => {
            let mut msg = [0u8; 72];
            let p = b"UserFaultContained vec=";
            msg[..p.len()].copy_from_slice(p);
            let mut pos = p.len();
            pos += format_u64_dec(vector, &mut msg[pos..]);
            let mid = b" err=";
            msg[pos..pos + mid.len()].copy_from_slice(mid);
            pos += mid.len();
            pos += format_u64_dec(error_code, &mut msg[pos..]);
            if vector == 19
                && let Some(mxcsr) = ferrum_kernel::arch::x86_64::fpu::read_mxcsr_if_ready()
            {
                let m = b" mxcsr=";
                msg[pos..pos + m.len()].copy_from_slice(m);
                pos += m.len();
                pos += format_u64_dec((mxcsr & 0x3F) as u64, &mut msg[pos..]);
            }
            emit_info(&msg[..pos]);
            if let Some((dom, tid, pid, _)) = user_runtime::current_caller_from_cpu_local() {
                // D5: Reuse authoritative Process/Domain/IPC/Completion/RecvRecovery teardown.
                let caller = ferrum_kernel::syscall::SyscallCaller {
                    domain: dom,
                    thread: tid,
                    process: pid,
                    peer_domain: user_runtime::peer_domain(),
                };
                let mut sink = |s: &[u8]| emit_info(s);
                let mut mgrs = ferrum_kernel::syscall::SyscallManagers {
                    domains: &user_runtime::DOMAINS,
                    revocation: &user_runtime::REVOCATION,
                    coord: &user_runtime::COORD,
                    ipc: &user_runtime::IPC,
                    completions: &user_runtime::COMPLETIONS,
                    recv_recovery: &user_runtime::RECV_RECOVERY,
                    procs: &user_runtime::PROCS,
                    threads: &user_runtime::THREADS,
                    sched: &user_runtime::SCHED,
                    wait_queues: &[],
                    diag_sink: &mut sink,
                };
                // D5: Transition the faulting Running Thread to Exited (IF=0, never resumes)
                // before invoking authoritative Process/Domain/IPC/Completion/RecvRecovery teardown.
                let _ = user_runtime::THREADS.request_exit(tid, -1);
                let _ = user_runtime::THREADS.finish_exit(tid);
                ferrum_kernel::syscall::terminate_user_process(&caller, &mut mgrs, -1);
                user_runtime::USER_EXIT_CODE.store((-1i32) as u64, Ordering::Release);
                user_runtime::handoff_to_scheduler(ThreadState::Exited);
            }
            // No active managed User Thread context to switch away from: fail closed.
            ferrum_exception_fatal(frame);
        }
        ExceptionDisposition::FatalKernel => ferrum_exception_fatal(frame),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_user_return_fatal(
    _frame: *const ferrum_kernel::syscall::SyscallFrame,
) -> ! {
    emit_fatal_and_halt(EVENT_EXCEPTION, b"invalid user return frame");
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_syscall_dispatch(frame: &mut ferrum_kernel::syscall::SyscallFrame) -> u64 {
    use ferrum_kernel::sync::WaitOutcome;
    use ferrum_kernel::syscall::{
        _user_copy_bytes, ABI_OK, ERR_ALREADY_TERMINAL, ERR_INTERNAL, ERR_UNKNOWN_SYSCALL,
        ERR_USER_COPY_FAULT, ERR_WOULD_BLOCK, ReturnPath, SyscallCaller, SyscallFlow,
        SyscallManagers, classify_return_path, dispatch_syscall, map_vmm_err,
    };
    use ferrum_kernel::thread::ThreadState;

    let (val, err) = if let Some((dom, tid, pid, user_cr3)) =
        user_runtime::current_caller_from_cpu_local()
    {
        let caller = SyscallCaller {
            domain: dom,
            thread: tid,
            process: pid,
            peer_domain: user_runtime::peer_domain(),
        };
        let mut diag_sink = |msg: &[u8]| emit_info(msg);
        let mut mgrs = SyscallManagers {
            domains: &user_runtime::DOMAINS,
            revocation: &user_runtime::REVOCATION,
            coord: &user_runtime::COORD,
            ipc: &user_runtime::IPC,
            completions: &user_runtime::COMPLETIONS,
            recv_recovery: &user_runtime::RECV_RECOVERY,
            procs: &user_runtime::PROCS,
            threads: &user_runtime::THREADS,
            sched: &user_runtime::SCHED,
            wait_queues: &[],
            diag_sink: &mut diag_sink,
        };
        let mut copy_in = |user_src: u64, dst: &mut [u8]| -> Result<(), u64> {
            ferrum_kernel::sync::check_may_user_copy().map_err(|_| ERR_INTERNAL)?;
            // 1. Extract the Thread's AddressSpaceRef under THREAD (55) and drop immediately
            //    so VMM (10) is acquired in strict rank order with zero global pin state.
            let as_ref = user_runtime::THREADS
                .user_address_space_ref(tid)
                .map_err(|_| ERR_INTERNAL)?
                .ok_or(ERR_INTERNAL)?;
            if as_ref.root_phys != user_cr3 {
                return Err(ERR_INTERNAL);
            }
            // 2. Pin under VMM (10) lock, then DROP lock before touching user memory.
            let copy_pin = KERNEL_VMM
                .with_vmm(|vmm| vmm.pin_user_copy_range_by_ref(as_ref, user_src, dst.len(), false))
                .map_err(|_| ERR_INTERNAL)?
                .map_err(map_vmm_err)?;
            // 3. Copy with NO locks held via fault-contained `_user_copy_bytes`.
            let fault = unsafe {
                _user_copy_bytes(
                    dst.as_mut_ptr(),
                    user_src as *const u8,
                    dst.len(),
                    copy_pin.start(),
                    copy_pin.end(),
                )
            };
            // 4. Reacquire VMM (10) lock to unpin.
            let unpin_res = KERNEL_VMM
                .with_vmm(|vmm| vmm.unpin_user_copy_range(copy_pin))
                .map_err(|_| ERR_INTERNAL)?;
            if fault != 0 {
                return Err(ERR_USER_COPY_FAULT);
            }
            unpin_res.map_err(|_| ERR_INTERNAL)
        };
        let mut copy_out = |user_dst: u64, src: &[u8]| -> Result<(), u64> {
            ferrum_kernel::sync::check_may_user_copy().map_err(|_| ERR_INTERNAL)?;
            // 1. Extract the Thread's AddressSpaceRef under THREAD (55) and drop immediately
            //    so VMM (10) is acquired in strict rank order with zero global pin state.
            let as_ref = user_runtime::THREADS
                .user_address_space_ref(tid)
                .map_err(|_| ERR_INTERNAL)?
                .ok_or(ERR_INTERNAL)?;
            if as_ref.root_phys != user_cr3 {
                return Err(ERR_INTERNAL);
            }
            // 2. Pin under VMM (10) lock, then DROP lock before touching user memory.
            let copy_pin = KERNEL_VMM
                .with_vmm(|vmm| vmm.pin_user_copy_range_by_ref(as_ref, user_dst, src.len(), true))
                .map_err(|_| ERR_INTERNAL)?
                .map_err(map_vmm_err)?;
            // 3. Copy with NO locks held via fault-contained `_user_copy_bytes`.
            let fault = unsafe {
                _user_copy_bytes(
                    user_dst as *mut u8,
                    src.as_ptr(),
                    src.len(),
                    copy_pin.start(),
                    copy_pin.end(),
                )
            };
            // 4. Reacquire VMM (10) lock to unpin.
            let unpin_res = KERNEL_VMM
                .with_vmm(|vmm| vmm.unpin_user_copy_range(copy_pin))
                .map_err(|_| ERR_INTERNAL)?;
            if fault != 0 {
                return Err(ERR_USER_COPY_FAULT);
            }
            unpin_res.map_err(|_| ERR_INTERNAL)
        };
        let out = dispatch_syscall(
            frame.rax,
            [
                frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
            ],
            caller,
            &mut mgrs,
            &mut copy_in,
            &mut copy_out,
        );
        match out.flow {
            SyscallFlow::Continue => (out.value, out.err),
            SyscallFlow::ThreadExit(code) | SyscallFlow::ProcessExit(code) => {
                user_runtime::USER_EXIT_CODE.store(code as u64, Ordering::Release);
                user_runtime::handoff_to_scheduler(ThreadState::Exited);
            }
            SyscallFlow::BlockSwitch { plan } => {
                // SAFETY: Scheduler prepared full SwitchPlan with no locks held;
                // apply destination CR3, TSS.rsp0, and CpuLocal before switching.
                unsafe {
                    user_runtime::apply_switch_plan_and_switch(plan);
                }
                // Resumed after wake/timeout/cancel: return exact WaitOutcome result.
                match user_runtime::THREADS.last_wait_outcome(caller.thread) {
                    Ok(Some(WaitOutcome::Woken)) => (1, ABI_OK),
                    Ok(Some(WaitOutcome::TimedOut)) => (0, ERR_WOULD_BLOCK),
                    Ok(Some(WaitOutcome::Cancelled)) => (0, ERR_ALREADY_TERMINAL),
                    _ => (0, ERR_INTERNAL),
                }
            }
        }
    } else {
        (0, ERR_UNKNOWN_SYSCALL)
    };

    frame.rax = val;
    frame.rdx = err;
    let path = classify_return_path(frame, false);
    match path {
        ReturnPath::Sysretq => 0,
        ReturnPath::Iretq => 1,
        ReturnPath::FatalTerminate => 2,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_exception_fatal(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    ferrum_kernel::sync::enter_fatal();
    if frame.vector == 14 {
        let info = classify_page_fault(frame.error_code, read_cr2());
        let cls: &[u8] = match info.class {
            PageFaultClass::NotPresent => b"NotPresent",
            PageFaultClass::ProtectionViolation => b"Protection",
            PageFaultClass::ReservedBitViolation => b"ReservedBit",
            PageFaultClass::NonCanonicalAccess => b"NonCanonical",
            PageFaultClass::UnsupportedUserMapping => b"UserMapping",
        };
        let mut msg = [0u8; 64];
        let p = b"page fault class=";
        msg[..p.len()].copy_from_slice(p);
        let mut pos = p.len();
        msg[pos..pos + cls.len()].copy_from_slice(cls);
        pos += cls.len();
        let mid = b" vec=014 err=";
        msg[pos..pos + mid.len()].copy_from_slice(mid);
        pos += mid.len();
        let err = frame.error_code as u32;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for i in 0..8 {
            msg[pos + i] = HEX[((err >> ((7 - i) * 4)) & 0xf) as usize];
        }
        pos += 8;
        #[cfg(feature = "test-wp10-user")]
        {
            let mut detail = *b"pf cr2=0000000000000000 rip=0000000000000000";
            let cr2_v = read_cr2();
            let rip_v = frame.rip;
            for i in 0..16 {
                detail[7 + i] = HEX[((cr2_v >> ((15 - i) * 4)) & 0xf) as usize];
                detail[28 + i] = HEX[((rip_v >> ((15 - i) * 4)) & 0xf) as usize];
            }
            emit_info(&detail);
        }
        emit_fatal_and_halt(EVENT_EXCEPTION, &msg[..pos]);
    }

    let mut msg = *b"fatal exception vec=000 err=00000000";
    let v = (frame.vector & 0xff) as u8;
    msg[20] = b'0' + (v / 100);
    msg[21] = b'0' + ((v / 10) % 10);
    msg[22] = b'0' + (v % 10);
    let err = frame.error_code as u32;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for i in 0..8 {
        let nibble = ((err >> ((7 - i) * 4)) & 0xf) as usize;
        msg[28 + i] = HEX[nibble];
    }
    emit_fatal_and_halt(EVENT_EXCEPTION, &msg);
}

fn format_u64_dec(mut v: u64, buf: &mut [u8]) -> usize {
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

fn emit_timer_tick(tick: u64, ns: u64) {
    let mut msg = [0u8; 64];
    let prefix = b"TimerTick tick=";
    msg[..prefix.len()].copy_from_slice(prefix);
    let mut pos = prefix.len();
    pos += format_u64_dec(tick, &mut msg[pos..]);
    let mid = b" ns=";
    msg[pos..pos + mid.len()].copy_from_slice(mid);
    pos += mid.len();
    pos += format_u64_dec(ns, &mut msg[pos..]);
    emit_info(&msg[..pos]);
}

fn emit_pmm_ready(total_frames: u64, free_frames: u64) {
    let mut msg = [0u8; 64];
    let prefix = b"PmmReady frames=";
    msg[..prefix.len()].copy_from_slice(prefix);
    let mut pos = prefix.len();
    pos += format_u64_dec(total_frames, &mut msg[pos..]);
    let mid = b" free=";
    msg[pos..pos + mid.len()].copy_from_slice(mid);
    pos += mid.len();
    pos += format_u64_dec(free_frames, &mut msg[pos..]);
    emit_info(&msg[..pos]);
}

/// Bounded, non-blocking external IRQ dispatcher called by `_irq_common` (`IF=0`).
/// Never allocates, never acquires ordinary locks, and never writes to COM1.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_irq_dispatch(frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame) {
    let _irq_ctx = ferrum_kernel::sync::enter_hard_irq();
    let vec = (frame.vector & 0xff) as u8;
    let Some(irq) = VectorTable::vector_to_pic_irq(vec) else {
        return;
    };
    // SAFETY: Single-core Kernel (`IF=0` inside Interrupt Gate); `EARLY_PIC` was initialized before `sti`.
    let pic = unsafe { &mut *core::ptr::addr_of_mut!(EARLY_PIC) };

    if pic.check_spurious(irq) {
        let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
            kind: DeferredKind::SpuriousIrq,
            irq,
            tick: 0,
            timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
            detail: vec as u64,
        });
        return;
    }

    if VECTOR_TABLE.owner_of_irq(irq) == IrqSource::TimerTick {
        match STORM_DETECTOR.record_irq(irq) {
            StormAction::ContainSource(line) => {
                let _ = pic.mask_irq(line);
                let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                    kind: DeferredKind::StormContained,
                    irq: line,
                    tick: MONOTONIC_CLOCK.ticks(),
                    timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
                    detail: 0,
                });
                pic.send_eoi(irq);
                return;
            }
            StormAction::AlreadyContained => {
                pic.send_eoi(irq);
                return;
            }
            StormAction::Allow => {}
        }

        let (tick, ns) = MONOTONIC_CLOCK.advance_tick();
        ferrum_kernel::sched::KERNEL_SCHEDULER.on_timer_tick_from_irq();
        let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
            kind: DeferredKind::TimerTick,
            irq,
            tick,
            timestamp_ns: ns,
            detail: 0,
        });
    }

    pic.send_eoi(irq);
}

/// Safe interrupt-return preemption boundary (`WP-08`).
/// Runs with `IF=0` after `ferrum_irq_dispatch` completes (`hard_irq_depth == 0`).
/// Only switches when the interrupted context had `IF=1`, no locks are held,
/// `preempt_count == 0`, and `KERNEL_SCHEDULER` has a pending reschedule.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_irq_maybe_preempt(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) {
    use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
    use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS};
    use ferrum_kernel::thread::ThreadState;

    if (frame.rflags & (1 << 9)) == 0 {
        return;
    }
    if !KERNEL_SCHEDULER.is_active() || !KERNEL_SCHEDULER.reschedule_pending() {
        return;
    }
    match KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, true, ThreadState::Ready) {
        Ok(Some(plan)) => {
            let _ = KERNEL_SCHEDULER.take_reschedule_pending();
            // SAFETY: `IF=0`, no locks held (`check_may_schedule()` passed), shared FP switch
            // helper runs exactly once before GPR-only `ferrum_context_switch` (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        Ok(None) => {
            let _ = KERNEL_SCHEDULER.take_reschedule_pending();
        }
        Err(_) => {
            // Preserve `reschedule_pending` when scheduling is deferred (e.g., lock held or preempt disabled).
        }
    }
}

#[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
#[unsafe(naked)]
unsafe extern "C" fn ferrum_thread_trampoline() -> ! {
    // Entered via `ret` from `ferrum_context_switch` with `RSP = stack_top - 8`
    // (`RSP % 16 == 8`, exact System V AMD64 entry alignment). Tail-jumping (`jmp`)
    // preserves `RSP % 16 == 8` at entry to `ferrum_thread_trampoline_rust`.
    core::arch::naked_asm!(
        "mov rdi, r12",
        "mov rsi, r13",
        "mov rdx, r14",
        "mov rcx, r15",
        "jmp {entry}",
        entry = sym ferrum_thread_trampoline_rust,
    );
}

#[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
extern "C" fn ferrum_thread_trampoline_rust(
    entry_addr: usize,
    arg: usize,
    _slot_idx: usize,
    _generation: usize,
) -> ! {
    use ferrum_kernel::arch::x86_64::context::{KernelThreadEntry, ferrum_context_switch};
    use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS};
    use ferrum_kernel::thread::ThreadState;

    // SAFETY: Scheduler locks were released prior to `ferrum_context_switch`; enable IF=1 for execution.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }
    // SAFETY: `entry_addr` was validated by `ThreadManager::initialize_thread`.
    let entry: KernelThreadEntry = unsafe { core::mem::transmute(entry_addr) };
    let exit_code = entry(arg);

    // SAFETY: Disable IF before exiting and switching to next runnable/idle context.
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    let _ = KERNEL_SCHEDULER.request_current_exit(&KERNEL_THREADS, exit_code);
    if let Ok(Some(plan)) =
        KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Exited)
    {
        // SAFETY: `IF=0`, no locks held, shared FP switch helper runs before `ferrum_context_switch` (`D6`).
        unsafe {
            ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                plan.prev_class,
                plan.prev_fpu_ptr,
                plan.next_class,
                plan.next_fpu_ptr,
            );
            ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
        }
    }
    terminal_halt();
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_nmi_emergency(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    // NMI-safe emergency slot only: no normal locks, no serial polling, no GS.
    let _ = NMI_EMERGENCY.record_nmi(frame.rip, frame.rsp);
    #[allow(unreachable_code)]
    terminal_halt();
}

/// Non-returning System V AMD64 Rust kernel entry called from `_start`.
#[unsafe(no_mangle)]
pub extern "C" fn ferrum_kernel_entry() -> ! {
    // SAFETY: Single-core boot (`IF=0`), initialize COM1 before publishing SERIAL_READY.
    unsafe {
        if (*core::ptr::addr_of_mut!(EARLY_COM1)).init() {
            SERIAL_READY.store(true, Ordering::Release);
        }
    }

    if INIT_STATE.advance(InitState::EntryStabilized).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"entry stabilization state failed");
    }
    emit_info(b"EntryStabilized");

    if ferrum_kernel::boot::publish_from_limine_requests(None).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"boot contract validation failed");
    }
    if INIT_STATE
        .advance(InitState::BootContractValidated)
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"boot contract state failed");
    }
    emit_info(b"BootContractValidated");

    let Ok(cpu_caps) = ferrum_kernel::arch::x86_64::cpu::ensure_nx_enabled() else {
        emit_fatal_and_halt(EVENT_STAGE, b"cpu validation or NX activation failed");
    };
    if ferrum_kernel::arch::x86_64::gdt_tss::validate_kernel_gdt_and_tss().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"gdt/tss validation failed");
    }
    if ferrum_kernel::arch::x86_64::cpu_local::install_boot_gs(
        ferrum_kernel::arch::x86_64::gdt_tss::KERNEL_TSS_SELECTOR,
    )
    .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"boot gs install failed");
    }
    if ferrum_kernel::arch::x86_64::idt::install_final_idt().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"final idt install failed");
    }
    if INIT_STATE
        .advance(InitState::ArchitectureInitialized)
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"arch init state failed");
    }
    emit_info(b"ArchitectureInitialized");

    if INIT_STATE.advance(InitState::ExceptionReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"exception ready state failed");
    }
    emit_info(b"ExceptionReady");

    #[cfg(feature = "test-fault-ud2")]
    // SAFETY: Controlled QEMU test-only #UD injection after ExceptionReady.
    unsafe {
        core::arch::asm!("ud2", options(noreturn));
    }

    #[cfg(feature = "test-fault-gp")]
    // SAFETY: Controlled QEMU test-only #GP(0x1230) injection via invalid DS selector.
    unsafe {
        core::arch::asm!("mov ax, 0x1230", "mov ds, ax", options(noreturn));
    }

    #[cfg(feature = "test-fault-df")]
    // SAFETY: Controlled QEMU test-only #DF injection by setting unmapped RSP then ud2.
    unsafe {
        core::arch::asm!("mov rsp, 0", "ud2", options(noreturn));
    }

    // --- WP-03: Interrupt Controller, Timer, Deferred Work, and Activation ---
    if VECTOR_TABLE.bind_pic_irq(0, IrqSource::TimerTick).is_err()
        || VECTOR_TABLE
            .bind_pic_irq(7, IrqSource::SpuriousMaster)
            .is_err()
        || VECTOR_TABLE
            .bind_pic_irq(15, IrqSource::SpuriousSlave)
            .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"irq vector bind failed");
    }
    // SAFETY: Single-core boot (`IF=0`), initialize and mask 8259A PIC before enabling IRQs.
    if unsafe { (*core::ptr::addr_of_mut!(EARLY_PIC)).init_and_mask_all() }.is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"pic init failed");
    }
    if INIT_STATE
        .advance(InitState::InterruptControllerReady)
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"pic state failed");
    }
    emit_info(b"InterruptControllerReady");

    let Ok(ns_per_tick) = EARLY_PIT.init_periodic(PIT_DEFAULT_HZ) else {
        emit_fatal_and_halt(EVENT_STAGE, b"pit init failed");
    };
    MONOTONIC_CLOCK.configure_ns_per_tick(ns_per_tick);
    if INIT_STATE.advance(InitState::TimerReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"timer state failed");
    }
    emit_info(b"TimerReady");

    #[cfg(feature = "test-wp03-queue-overflow")]
    {
        use ferrum_kernel::irq::deferred::{DEFERRED_QUEUE_CAP, DeferredQueueError};
        for i in 0..DEFERRED_QUEUE_CAP {
            let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                kind: DeferredKind::TimerTick,
                irq: 0,
                tick: (i + 1) as u64,
                timestamp_ns: 0,
                detail: 0,
            });
        }
        let ovf = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem::empty());
        if ovf == Err(DeferredQueueError::Full) && DEFERRED_QUEUE.overflow_count() == 1 {
            while DEFERRED_QUEUE.drain_one().is_some() {}
            emit_info(b"DeferredOverflowVerified");
        } else {
            emit_fatal_and_halt(EVENT_STAGE, b"deferred overflow check failed");
        }
    }

    #[cfg(not(feature = "test-wp03-timer-fail"))]
    // SAFETY: Single-core boot (`IF=0`); IDT + PIC + PIT are validated, unmask IRQ0 only.
    if unsafe { (*core::ptr::addr_of_mut!(EARLY_PIC)).unmask_irq(0) }.is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"pic unmask irq0 failed");
    }

    if INIT_STATE.advance(InitState::InterruptsActive).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"interrupts active state failed");
    }
    emit_info(b"InterruptsActive");

    // Controlled IF activation only after InterruptsActive is published.
    // SAFETY: Final 256-entry IDT, masked PIC except IRQ0, and PIT are all active.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }

    #[cfg(feature = "test-wp03-storm")]
    {
        // Trigger storm containment on IRQ0 by draining without calling record_drain_progress
        // (or waiting for >32 consecutive ticks) until StormDetector masks IRQ0.
        let mut storm_seen = false;
        for _ in 0..2_000_000 {
            if let Some(item) = DEFERRED_QUEUE.drain_one()
                && item.kind == DeferredKind::StormContained
            {
                storm_seen = true;
                break;
            }
            // SAFETY: IF=1, wait for next timer interrupt.
            unsafe {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
        }
        if storm_seen && STORM_DETECTOR.is_contained(0) {
            emit_info(b"StormContained");
        } else {
            emit_fatal_and_halt(EVENT_STAGE, b"storm containment failed");
        }
    }

    #[cfg(not(feature = "test-wp03-storm"))]
    {
        let mut drained_ticks = 0u64;
        let mut prev_ns = MonotonicInstant::ZERO;
        let budget: usize = if cfg!(feature = "test-wp03-timer-fail") {
            500
        } else {
            2_000_000
        };
        for _ in 0..budget {
            while let Some(item) = DEFERRED_QUEUE.drain_one() {
                if item.kind == DeferredKind::TimerTick {
                    STORM_DETECTOR.record_drain_progress(item.irq);
                    emit_timer_tick(item.tick, item.timestamp_ns);
                    let cur = MONOTONIC_CLOCK.now();
                    if cur <= prev_ns {
                        emit_fatal_and_halt(EVENT_STAGE, b"monotonic clock did not advance");
                    }
                    prev_ns = cur;
                    drained_ticks += 1;
                }
            }
            if drained_ticks >= 3 {
                break;
            }
            if !cfg!(feature = "test-wp03-timer-fail") {
                // SAFETY: IF=1; halt until next timer interrupt wakes CPU.
                unsafe {
                    core::arch::asm!("hlt", options(nomem, nostack));
                }
            }
        }
        if drained_ticks == 0 {
            emit_fatal_and_halt(EVENT_STAGE, b"timer delivery failed");
        }
        emit_info(b"TimerProgressVerified");
    }

    // --- WP-04: Physical Memory Manager initialization ---
    // SAFETY: Single-core Kernel; disable maskable interrupts before terminal halt/PMM init.
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    let Some(contract) = ferrum_kernel::boot::published_contract() else {
        emit_fatal_and_halt(EVENT_STAGE, b"pmm missing boot contract");
    };
    let Ok(pmm_stats) = KERNEL_PMM.init_from_contract(contract) else {
        emit_fatal_and_halt(EVENT_STAGE, b"pmm init failed");
    };
    if pmm_stats.total_admitted_frames == 0 {
        emit_fatal_and_halt(EVENT_STAGE, b"pmm zero usable frames");
    }
    if INIT_STATE.advance(InitState::PmmReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"pmm state failed");
    }
    emit_pmm_ready(pmm_stats.total_admitted_frames, pmm_stats.free_frames);

    // --- WP-05: Kernel-owned root Page Table, CR3 activation, and VMM ---
    unsafe extern "C" {
        static __text_start: u8;
        static __text_end: u8;
        static __rodata_start: u8;
        static __rodata_end: u8;
        static __data_start: u8;
        static __kernel_image_end: u8;
    }
    let Some(hhdm_offset) = contract.hhdm_offset else {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm missing hhdm");
    };
    let t_start = core::ptr::addr_of!(__text_start) as u64;
    let t_end = core::ptr::addr_of!(__text_end) as u64;
    let r_start = core::ptr::addr_of!(__rodata_start) as u64;
    let r_end = core::ptr::addr_of!(__rodata_end) as u64;
    let d_start = core::ptr::addr_of!(__data_start) as u64;
    let d_end = core::ptr::addr_of!(__kernel_image_end) as u64;
    let Ok(text_vr) = VirtRange::from_base_pages(t_start, (t_end - t_start) / 4096) else {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm invalid text range");
    };
    let Ok(ro_vr) = VirtRange::from_base_pages(r_start, (r_end - r_start) / 4096) else {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm invalid rodata range");
    };
    let Ok(data_vr) = VirtRange::from_base_pages(d_start, (d_end - d_start) / 4096) else {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm invalid data range");
    };
    let layout = KernelLayoutInfo {
        text: text_vr,
        rodata: ro_vr,
        data: data_vr,
        kernel_phys_base: contract.kernel_image.phys_range.start(),
        kernel_virt_base: contract.kernel_image.virtual_base,
        hhdm_offset,
    };
    // Stage `/boot/diag-service.elf` for normal production boot (WP-11) while Limine's
    // initial CR3 (which maps BootModule pages in HHDM) is still active.
    #[cfg(not(any(
        feature = "test-fault-ud2",
        feature = "test-fault-gp",
        feature = "test-fault-df",
        feature = "test-wp03-queue-overflow",
        feature = "test-wp03-storm",
        feature = "test-wp03-timer-fail",
        feature = "test-wp04-pmm",
        feature = "test-wp05-vmm",
        feature = "test-wp05-pf",
        feature = "test-wp05-nx",
        feature = "test-wp05-ro-write",
        feature = "test-wp06-sync",
        feature = "test-wp07-cap",
        feature = "test-wp08-sched",
        feature = "test-wp09-ipc",
        feature = "test-wp10-user",
        feature = "test-wp13-fpu",
    )))]
    let wp11_staged_elf: Option<(ferrum_kernel::pmm::FrameExtentHandle, usize)> = {
        use ferrum_kernel::boot::MAX_BOOT_MODULES;
        let mut found = None;
        for i in 0..MAX_BOOT_MODULES {
            if let Some(m) = contract.modules.get(i) {
                let name = m.name.as_bytes();
                if name.ends_with(b"diag-service.elf") || name == b"diag-service" {
                    found = Some(m.phys_range);
                    break;
                }
            }
        }
        let mod_range =
            found.unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 module not found"));
        let mod_len = mod_range.len() as usize;
        if mod_len == 0 || mod_len > ferrum_kernel::loader::MAX_USER_ELF_SIZE {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 module size invalid");
        }
        let pages = mod_range.len().div_ceil(4096);
        let ext = KERNEL_PMM
            .with_allocator(|pmm| pmm.allocate_frames(pages, 1))
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 stage alloc failed"));
        let dst = (hhdm_offset.saturating_add(ext.start_phys())) as *mut u8;
        let src = (hhdm_offset.saturating_add(mod_range.start())) as *const u8;
        // SAFETY: Limine's active CR3 maps both BootModule `src` and PMM-owned `dst` in HHDM.
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, mod_len);
        }
        Some((ext, mod_len))
    };

    // Stage `/boot/ring3-integration-test.elf` into a PMM-owned Usable RAM extent while Limine's
    // initial CR3 (which maps BootModule pages in HHDM) is still active.
    #[cfg(any(feature = "test-wp10-user", feature = "test-wp13-fpu"))]
    let wp10_staged_elf: Option<(u64, usize)> = {
        use ferrum_kernel::boot::MAX_BOOT_MODULES;
        let mut found = None;
        for i in 0..MAX_BOOT_MODULES {
            if let Some(m) = contract.modules.get(i) {
                let name = m.name.as_bytes();
                if name.ends_with(b"ring3-integration-test.elf")
                    || name == b"ring3-integration-test"
                {
                    found = Some(m.phys_range);
                    break;
                }
            }
        }
        let mod_range =
            found.unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 module not found"));
        let mod_len = mod_range.len() as usize;
        if mod_len == 0 || mod_len > ferrum_kernel::loader::MAX_USER_ELF_SIZE {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 module size invalid");
        }
        let pages = mod_range.len().div_ceil(4096);
        let ext = KERNEL_PMM
            .with_allocator(|pmm| pmm.allocate_frames(pages, 1))
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 stage alloc failed"));
        let dst = (hhdm_offset.saturating_add(ext.start_phys())) as *mut u8;
        let src = (hhdm_offset.saturating_add(mod_range.start())) as *const u8;
        // SAFETY: Limine's active CR3 maps both BootModule `src` and PMM-owned `dst` in HHDM.
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, mod_len);
        }
        Some((ext.start_phys(), mod_len))
    };

    let mut hhdm_mem = HhdmPageAccessor {
        hhdm_offset,
        phys_limit: contract.phys_addr_width.exclusive_limit(),
    };
    let hw_tlb = X86Tlb;
    if KERNEL_VMM
        .init_kernel_space(
            &mut hhdm_mem,
            &hw_tlb,
            contract,
            layout,
            cpu_caps.nx_enabled,
            cpu_caps.wp_enabled,
        )
        .is_err()
    {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm kernel space init failed");
    }
    if INIT_STATE.advance(InitState::VmmReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm state failed");
    }
    emit_info(b"VmmReady");

    #[cfg(feature = "test-wp05-vmm")]
    {
        use ferrum_kernel::pmm::ReclaimOutcome;
        use ferrum_kernel::vmm::{KERNEL_HALF_BASE, MapPermissions, VmmError};

        let ok = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM
                .with_allocator(|pmm| {
                    let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                    if vmm.activate(&hw_tlb, &h) != Err(VmmError::NotPublished) {
                        return None;
                    }
                    let b1 = pmm.allocate_frames(1, 1).ok()?;
                    let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                    vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        vr,
                        &b1,
                        0,
                        MapPermissions::USER_RW,
                    )
                    .ok()?;

                    // Reject upper-half mutation.
                    let kr = VirtRange::from_base_pages(KERNEL_HALF_BASE, 1).ok()?;
                    if vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        kr,
                        &b1,
                        0,
                        MapPermissions::USER_RW,
                    ) != Err(VmmError::ProtectedKernelRange)
                    {
                        return None;
                    }

                    vmm.publish(&hhdm_mem, &h).ok()?;
                    vmm.activate(&hw_tlb, &h).ok()?;

                    // Hardware translation write/read at 0x0040_0000!
                    // SAFETY: 0x0040_0000 is freshly mapped RW in active CR3.
                    unsafe {
                        let ptr = 0x0040_0000u64 as *mut u64;
                        core::ptr::write_volatile(ptr, 0x5750_3035_564D_4D21u64);
                        if core::ptr::read_volatile(ptr) != 0x5750_3035_564D_4D21u64 {
                            return None;
                        }
                    }

                    // Active protect downgrade RW -> R + invlpg.
                    vmm.protect_user_range(&mut hhdm_mem, &hw_tlb, &h, vr, MapPermissions::USER_R)
                        .ok()?;

                    // Active unmap + invlpg + VMM-bound reclaim -> safe PMM Freed.
                    if vmm
                        .unmap_and_reclaim_backing(pmm, &mut hhdm_mem, &hw_tlb, &h, vr, b1)
                        .ok()?
                        != ReclaimOutcome::Freed
                    {
                        return None;
                    }

                    // Inactive unmap -> Quarantined.
                    let b2 = pmm.allocate_frames(1, 1).ok()?;
                    let vr2 = VirtRange::from_base_pages(0x0050_0000, 1).ok()?;
                    vmm.map_user_range(
                        pmm,
                        &mut hhdm_mem,
                        &hw_tlb,
                        &h,
                        vr2,
                        &b2,
                        0,
                        MapPermissions::USER_RW,
                    )
                    .ok()?;
                    vmm.deactivate_to_kernel(&hw_tlb).ok()?;
                    if vmm
                        .unmap_and_reclaim_backing(pmm, &mut hhdm_mem, &hw_tlb, &h, vr2, b2)
                        .ok()?
                        != ReclaimOutcome::Quarantined
                    {
                        return None;
                    }

                    match vmm.destroy(pmm, &mut hhdm_mem, h) {
                        Ok(()) => Some(Ok(())),
                        Err((_error, unresolved)) => Some(Err(unresolved)),
                    }
                })
                .ok()
                .flatten()
        });
        match ok {
            Ok(Some(Ok(()))) => emit_info(b"Wp05VmmVerified"),
            Ok(Some(Err(_unresolved_handle))) => {
                emit_fatal_and_halt(EVENT_STAGE, b"wp05 vmm destroy failed")
            }
            _ => emit_fatal_and_halt(EVENT_STAGE, b"wp05 vmm runtime test failed"),
        }
    }

    #[cfg(feature = "test-wp05-pf")]
    {
        use ferrum_kernel::vmm::MapPermissions;
        let _ = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM.with_allocator(|pmm| {
                let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                let b1 = pmm.allocate_frames(1, 1).ok()?;
                let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                vmm.map_user_range(
                    pmm,
                    &mut hhdm_mem,
                    &hw_tlb,
                    &h,
                    vr,
                    &b1,
                    0,
                    MapPermissions::USER_RW,
                )
                .ok()?;
                vmm.publish(&hhdm_mem, &h).ok()?;
                vmm.activate(&hw_tlb, &h).ok()?;
                let _ = vmm
                    .unmap_user_range(pmm, &mut hhdm_mem, &hw_tlb, &h, vr)
                    .ok()?;
                // Hardware access after invlpg must trigger #PF (NotPresent)!
                // SAFETY: Intentionally triggers controlled #PF after unmap + invlpg.
                unsafe {
                    let _ = core::ptr::read_volatile(0x0040_0000u64 as *const u64);
                }
                Some(())
            })
        });
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 pf did not trigger");
    }

    #[cfg(feature = "test-wp05-nx")]
    {
        use ferrum_kernel::vmm::MapPermissions;
        let _ = KERNEL_VMM.with_vmm(|vmm| {
            KERNEL_PMM.with_allocator(|pmm| {
                let h = vmm.create_address_space(pmm, &mut hhdm_mem).ok()?;
                let b1 = pmm.allocate_frames(1, 1).ok()?;
                let vr = VirtRange::from_base_pages(0x0040_0000, 1).ok()?;
                vmm.map_user_range(
                    pmm,
                    &mut hhdm_mem,
                    &hw_tlb,
                    &h,
                    vr,
                    &b1,
                    0,
                    MapPermissions::USER_RW,
                )
                .ok()?;
                vmm.publish(&hhdm_mem, &h).ok()?;
                vmm.activate(&hw_tlb, &h).ok()?;
                // Write `ret` (0xC3) into RW+NX page, then attempt instruction fetch.
                // Hardware NX enforcement traps with #PF ProtectionViolation (P=1, I/D=1 -> 0x11).
                // SAFETY: Controlled NX fault verification on active CR3.
                unsafe {
                    core::ptr::write_volatile(0x0040_0000u64 as *mut u8, 0xC3);
                    let f: extern "C" fn() = core::mem::transmute(0x0040_0000usize);
                    f();
                }
                Some(())
            })
        });
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 nx fault did not trigger");
    }

    #[cfg(feature = "test-wp05-ro-write")]
    {
        // Attempt supervisor-mode write to read-only Kernel `.rodata` mapping.
        // With CR0.WP enabled, hardware traps with #PF ProtectionViolation (P=1, W=1, U=0 -> 0x03).
        // SAFETY: Intentionally triggers controlled CR0.WP protection fault on `.rodata`.
        unsafe {
            core::ptr::write_volatile(r_start as *mut u64, 0xDEAD_BEEF_CAFE_BABEu64);
        }
        emit_fatal_and_halt(EVENT_STAGE, b"wp05 ro write did not trigger");
    }

    #[cfg(feature = "test-wp04-pmm")]
    {
        use ferrum_kernel::boot::MemoryClass;
        use ferrum_kernel::pmm::PmmError;

        let ok = KERNEL_PMM.with_allocator(|pmm| {
            let before = pmm.stats();
            let h1 = pmm.allocate_frames(1, 1).ok()?;
            let h2 = pmm.allocate_frames(4, 4).ok()?;
            if h1.start_phys() % 4096 != 0 || h2.start_phys() % 16384 != 0 {
                return None;
            }
            if !(h1.range().end() <= h2.range().start() || h2.range().end() <= h1.range().start()) {
                return None;
            }
            // Verify allocated ranges lie inside admitted Usable regions of BootContract.
            let in_usable = |r: ferrum_kernel::boot::PhysRange| {
                (0..contract.memory_map.len()).any(|idx| {
                    contract.memory_map.get(idx).is_some_and(|reg| {
                        reg.class == MemoryClass::Usable
                            && reg.overlay_mask == 0
                            && r.start() >= reg.range.start()
                            && r.end() <= reg.range.end()
                    })
                })
            };
            if !in_usable(h1.range()) || !in_usable(h2.range()) {
                return None;
            }
            let st = pmm.stats();
            if st.allocated_frames != before.allocated_frames + 5
                || st.free_frames != before.free_frames - 5
            {
                return None;
            }
            if pmm.allocate_frames(0, 1) != Err(PmmError::ZeroFrameCount) {
                return None;
            }
            if pmm.allocate_frames(st.total_admitted_frames + 1, 1)
                != Err(PmmError::FragmentedOrExhausted)
            {
                return None;
            }
            // Controlled HHDM write/read verification on allocated frame h1 when HHDM <4GiB holds.
            if let Some(hhdm) = contract.hhdm_offset
                && h1.range().end() <= 0x1_0000_0000
                && let Some(vaddr) = hhdm.checked_add(h1.start_phys())
                && vaddr >= 0xFFFF_8000_0000_0000
            {
                let ptr = vaddr as *mut u64;
                // SAFETY: `h1` is an exclusively allocated Usable RAM frame <4GiB mapped by Limine HHDM.
                unsafe {
                    core::ptr::write_volatile(ptr, 0xF344_504D_4D5F_3034u64);
                    if core::ptr::read_volatile(ptr) != 0xF344_504D_4D5F_3034u64 {
                        return None;
                    }
                }
            }
            pmm.rollback_unpublished(h1).ok()?;
            pmm.rollback_unpublished(h2).ok()?;
            let after = pmm.stats();
            if after != before {
                return None;
            }
            Some(())
        });
        if matches!(ok, Ok(Some(()))) {
            emit_info(b"Wp04PmmVerified");
        } else {
            emit_fatal_and_halt(EVENT_STAGE, b"wp04 pmm runtime test failed");
        }
    }

    #[cfg(feature = "test-wp06-sync")]
    {
        use ferrum_kernel::irq::{
            interrupts_enabled, restore_interrupts, save_and_disable_interrupts,
        };
        use ferrum_kernel::pmm::PmmError;
        use ferrum_kernel::sync::{
            IrqLock, LockRank, SyncError, WaitOutcome, WaitQueue, check_may_block, enter_hard_irq,
            preempt_count, preemptible,
        };
        use ferrum_kernel::vmm::VmmError;

        let was_if_entry = save_and_disable_interrupts();
        let irq_low = IrqLock::new(LockRank::VMM, 1u32);
        let irq_high = IrqLock::new(LockRank::PMM, 2u32);

        // 1. IF=0 preservation across IrqLock.
        {
            let g = irq_low.try_lock().expect("irq_low at IF=0");
            assert!(!interrupts_enabled());
            let _ = *g;
        }
        assert!(!interrupts_enabled());

        // 2. IF=1 save/disable/restore across nested IrqLock guards.
        restore_interrupts(true);
        assert!(interrupts_enabled());
        {
            let _g1 = irq_low.try_lock().expect("irq_low at IF=1");
            assert!(!interrupts_enabled());
            {
                let _g2 = irq_high.try_lock().expect("irq_high nested");
                assert!(!interrupts_enabled());
            }
            assert!(!interrupts_enabled());
        }
        assert!(interrupts_enabled());

        // 3. VMM -> PMM rank order, blocking-while-locked check, and reverse-rank rejection.
        let vmm_pmm_ok = KERNEL_VMM
            .with_vmm(|_vmm| {
                if check_may_block() != Err(SyncError::BlockingWhileLocked) {
                    return false;
                }
                KERNEL_PMM
                    .with_allocator(|pmm| pmm.stats().free_frames > 0)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !vmm_pmm_ok || !preemptible() || preempt_count() != 0 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp06 vmm->pmm sync failed");
        }

        #[cfg(debug_assertions)]
        {
            let rev = KERNEL_PMM.with_allocator(|_| KERNEL_VMM.with_vmm(|_| ()));
            if rev != Ok(Err(VmmError::SyncViolation(SyncError::RankViolation))) {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 reverse rank not rejected");
            }
        }

        // 4. Hard IRQ context rejects TaskLock (KERNEL_PMM) while allowing IrqLock.
        {
            let _irq_ctx = enter_hard_irq();
            if KERNEL_PMM.with_allocator(|_| ())
                != Err(PmmError::SyncViolation(SyncError::ForbiddenInHardIrq))
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 hard irq task lock not rejected");
            }
            if irq_low.try_lock().is_err() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp06 hard irq IrqLock failed");
            }
        }

        // 5. WaitQueue Lost-Wakeup-free cycle.
        let wq = WaitQueue::new();
        let tok = wq.register_waiter().expect("register waiter");
        if !wq.wake_one().expect("wake_one")
            || wq.check_blocking_and_poll(tok) != Ok(Some(WaitOutcome::Woken))
            || wq.consume_outcome(tok) != Ok(Some(WaitOutcome::Woken))
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp06 waitqueue failed");
        }

        if !was_if_entry {
            let _ = save_and_disable_interrupts();
        }
        emit_info(b"Wp06SyncVerified");
    }

    #[cfg(feature = "test-wp07-cap")]
    {
        use ferrum_kernel::cap::{
            AckOutcome, CapError, CapScope, CommitTransferResult, DomainAuthority, DomainId,
            RIGHT_DERIVE, RIGHT_READ, RIGHT_TRANSFER, ResourceAuditEffect, ResourceIdentity,
            ResourceKind, ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
            acknowledge_transfer, commit_transfer, reserve_transfer_destination,
            reserve_transfer_source,
        };
        use ferrum_kernel::sync::{SyncError, enter_hard_irq};

        let d1 = DomainAuthority::new(DomainId(1));
        let d2 = DomainAuthority::new(DomainId(2));
        let rev = RevocationAuthority::new();
        let coord = TransferCoordinator::new();
        let res = ResourceIdentity::new(ResourceKind::Channel, 77, 1);
        let rights = ResourceRights::new(
            ResourceKind::Channel,
            RIGHT_READ | RIGHT_DERIVE | RIGHT_TRANSFER,
        )
        .expect("channel rights");
        let read_req = ResourceRights::new(ResourceKind::Channel, RIGHT_READ).expect("read");

        let (h1, c1) = d1
            .grant_root(&rev, res, rights, CapScope::Badge(9))
            .expect("grant_root");
        let (h_child, c_child) = d1
            .derive_local(&rev, h1, c1, read_req, CapScope::Badge(9))
            .expect("derive_local");
        let lease_c = d1.lookup_lease(h_child).expect("lookup child");
        let mut probe = ResourceAuditEffect;
        if d1.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_c,
            res,
            read_req,
            &CapScope::Badge(9),
            &mut probe,
        ) != Ok(77)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 pre-revoke commit failed");
        }

        // Move (h1, c1) -> d2, then revoke from d2 and verify d1 child lease fails with Revoked.
        let tx = reserve_transfer_source(&coord, &d1, &rev, h1, c1, TransferMode::Move)
            .expect("reserve src");
        reserve_transfer_destination(&coord, &d2, tx).expect("reserve dst");
        let CommitTransferResult::InstalledPendingAck {
            tx_id,
            handle: h2,
            cap: c2,
        } = commit_transfer(&coord, &d1, &d2, &rev, tx).expect("commit transfer")
        else {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 transfer not installed");
        };
        if acknowledge_transfer(&coord, tx_id) != Ok(AckOutcome::Acknowledged) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 transfer ack failed");
        }
        if d1.lookup_lease(h1) != Err(CapError::StaleHandle) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 moved handle still valid");
        }
        if d2.revoke_handle(&rev, h2, c2).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 revoke failed");
        }
        if d1.commit_effect(
            &rev,
            h_child,
            c_child,
            &lease_c,
            res,
            read_req,
            &CapScope::Badge(9),
            &mut probe,
        ) != Err(CapError::Revoked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp07 revoked lease not rejected");
        }
        d1.release_lease(&rev, lease_c)
            .expect("release child lease");

        {
            let _irq = enter_hard_irq();
            if d2.lookup_lease(h2) != Err(CapError::SyncViolation(SyncError::ForbiddenInHardIrq)) {
                emit_fatal_and_halt(EVENT_STAGE, b"wp07 hard irq not rejected");
            }
        }
        emit_info(b"Wp07CapVerified");
    }

    #[cfg(feature = "test-wp08-sched")]
    {
        use core::sync::atomic::{AtomicUsize, Ordering as AtOrd};
        use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
        use ferrum_kernel::cap::{
            CapError, CapScope, RIGHT_READ, RIGHT_USE, ResourceIdentity, ResourceKind,
            ResourceRights, RevocationAuthority,
        };
        use ferrum_kernel::domain::{DomainError, DomainKind, DomainManager};
        use ferrum_kernel::proc::{ProcessManager, ProcessState};
        use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS, WaitBlockResult};
        use ferrum_kernel::sync::{WaitOutcome, WaitQueue};
        use ferrum_kernel::thread::{
            KernelStackDescriptor, ThreadAddressSpace, ThreadError, ThreadPriority, ThreadState,
        };

        #[repr(C, align(16))]
        struct AlignedStack([u8; 16 * 1024]);

        static mut STACK_A: AlignedStack = AlignedStack([0; 16 * 1024]);
        static mut STACK_B: AlignedStack = AlignedStack([0; 16 * 1024]);
        static mut STACK_P: AlignedStack = AlignedStack([0; 16 * 1024]);
        static WP08_WAITQ: WaitQueue = WaitQueue::new();
        static WORKER_A_STAGE: AtomicUsize = AtomicUsize::new(0);
        static WORKER_B_STAGE: AtomicUsize = AtomicUsize::new(0);
        static WP08_DOMAINS: DomainManager = DomainManager::new();
        static WP08_PROCS: ProcessManager = ProcessManager::new();
        static WP08_REV: RevocationAuthority = RevocationAuthority::new();

        fn worker_a(_arg: usize) -> i32 {
            // 1. Run until a real timer-IRQ preemption occurs (`STAGE` advances).
            let start_ticks = MONOTONIC_CLOCK.ticks();
            while MONOTONIC_CLOCK.ticks() <= start_ticks + 1 {
                STORM_DETECTOR.record_drain_progress(0);
                // SAFETY: `IF=1` in kernel thread; wait for timer IRQ.
                unsafe {
                    core::arch::asm!("hlt", options(nomem, nostack));
                }
            }
            // 2. Register on `WP08_WAITQ` before publishing `STAGE = 1` so `worker_b`
            //    can never miss the registration (signal-before-block or wake-from-Blocked).
            let tok = WP08_WAITQ.register_waiter().expect("register waiter");
            WORKER_A_STAGE.store(1, AtOrd::Release);
            // Keep the waiter-to-Blocked transition atomic with respect to timer IRQs.
            // The scheduler may publish Blocked before returning a SwitchRequired plan;
            // IF must therefore already be clear before entering prepare_block_on_wait.
            unsafe {
                core::arch::asm!("cli", options(nomem, nostack));
            }
            let block_result = KERNEL_SCHEDULER
                .prepare_block_on_wait(
                    &KERNEL_THREADS,
                    &WP08_WAITQ,
                    tok,
                    MONOTONIC_CLOCK.now().as_nanos(),
                )
                .expect("prepare block");
            match block_result {
                WaitBlockResult::Immediate(WaitOutcome::Woken) => {
                    // No context switch was required; restore the Kernel Thread's IF=1 contract.
                    unsafe {
                        core::arch::asm!("sti", options(nomem, nostack));
                    }
                }
                WaitBlockResult::Immediate(other) => {
                    emit_fatal_and_halt(
                        EVENT_STAGE,
                        match other {
                            WaitOutcome::Cancelled => b"wp08 unexpected cancel",
                            WaitOutcome::TimedOut => b"wp08 unexpected timeout",
                            WaitOutcome::Woken => b"unreachable",
                        },
                    );
                }
                WaitBlockResult::SwitchRequired { plan } => {
                    // SAFETY: IF was cleared before the scheduler published Blocked; no locks are held.
                    // Keep it clear through the eager FP/GPR switch, then restore IF=1 when this
                    // Thread is later resumed with its saved IF=0 context.
                    unsafe {
                        ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                            plan.prev_class,
                            plan.prev_fpu_ptr,
                            plan.next_class,
                            plan.next_fpu_ptr,
                        );
                        ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
                        core::arch::asm!("sti", options(nomem, nostack));
                    }
                    let outcome = KERNEL_SCHEDULER
                        .current_thread()
                        .ok()
                        .flatten()
                        .and_then(|id| KERNEL_THREADS.last_wait_outcome(id).ok().flatten());
                    if outcome != Some(WaitOutcome::Woken) {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp08 wait outcome not woken");
                    }
                }
            }
            WORKER_A_STAGE.store(2, AtOrd::Release);
            11
        }

        fn worker_b(_arg: usize) -> i32 {
            WORKER_B_STAGE.store(1, AtOrd::Release);
            // Wait briefly for worker_a to block, then wake it via `wake_one_waiter`.
            let mut spins = 0usize;
            while WORKER_A_STAGE.load(AtOrd::Acquire) < 1 && spins < 32 {
                STORM_DETECTOR.record_drain_progress(0);
                // SAFETY: `IF=1` in kernel thread.
                unsafe {
                    core::arch::asm!("hlt", options(nomem, nostack));
                }
                spins += 1;
            }
            let _ = KERNEL_SCHEDULER.wake_one_waiter(&KERNEL_THREADS, &WP08_WAITQ);
            WORKER_B_STAGE.store(2, AtOrd::Release);
            22
        }

        fn user_dummy(_arg: usize) -> i32 {
            0
        }

        KERNEL_SCHEDULER.init().expect("init scheduler");

        // 1. KernelWorker isolation + Domain identity separation checks.
        let kw = WP08_DOMAINS
            .create_kernel_worker_context()
            .expect("kernel worker ctx");
        let dom_a = WP08_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_a");
        let dom_b = WP08_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_b");
        let res = ResourceIdentity {
            kind: ResourceKind::Channel,
            id: 77,
            generation: 1,
        };
        let rights =
            ResourceRights::new(ResourceKind::Channel, RIGHT_USE | RIGHT_READ).expect("rights");
        let (h_a, _c_a) = WP08_DOMAINS
            .grant_root(&WP08_REV, dom_a, res, rights, CapScope::Full)
            .expect("grant dom_a");
        if WP08_DOMAINS.lookup_lease(dom_b, h_a) != Err(DomainError::Cap(CapError::WrongDomain)) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 cross-domain handle accepted");
        }
        if KERNEL_THREADS.allocate_thread(&WP08_DOMAINS, dom_a, None, ThreadPriority::Normal)
            != Err(ThreadError::IncompatibleDomainKind)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 kernel worker allowed user domain");
        }

        // 2. Allocate both real Kernel worker Threads under `kw.domain_id` (`KernelWorker`).
        let ta = KERNEL_THREADS
            .allocate_thread(&WP08_DOMAINS, kw.domain_id, None, ThreadPriority::Normal)
            .expect("alloc thread a");
        let tb = KERNEL_THREADS
            .allocate_thread(&WP08_DOMAINS, kw.domain_id, None, ThreadPriority::Normal)
            .expect("alloc thread b");

        let (bot_a, top_a, bot_b, top_b, bot_p, top_p) = {
            let pa = core::ptr::addr_of!(STACK_A) as usize;
            let pb = core::ptr::addr_of!(STACK_B) as usize;
            let pp = core::ptr::addr_of!(STACK_P) as usize;
            (pa, pa + 16 * 1024, pb, pb + 16 * 1024, pp, pp + 16 * 1024)
        };
        KERNEL_THREADS
            .initialize_thread(
                ta,
                KernelStackDescriptor {
                    bottom: bot_a,
                    top: top_a,
                    backing: None,
                },
                ferrum_thread_trampoline,
                worker_a,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init a");
        KERNEL_THREADS
            .initialize_thread(
                tb,
                KernelStackDescriptor {
                    bottom: bot_b,
                    top: top_b,
                    backing: None,
                },
                ferrum_thread_trampoline,
                worker_b,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init b");

        KERNEL_THREADS.mark_ready(ta).expect("mark a ready");
        KERNEL_THREADS.mark_ready(tb).expect("mark b ready");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, ta)
            .expect("enqueue a");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, tb)
            .expect("enqueue b");

        // Trigger initial dispatch from idle bootstrap context (`IF=0` across unified switch helper).
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: Switching from idle/bootstrap stack into `ta` via shared FP helper (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }

        // Idle loop: wait with `IF=1` for timer IRQs and worker completion.
        let mut idle_iters = 0usize;
        loop {
            STORM_DETECTOR.record_drain_progress(0);
            let sa = KERNEL_THREADS.thread_state(ta);
            let sb = KERNEL_THREADS.thread_state(tb);
            if sa == Ok(ThreadState::Exited) && sb == Ok(ThreadState::Exited) {
                break;
            }
            if idle_iters > 200 {
                emit_fatal_and_halt(EVENT_STAGE, b"wp08 threads did not complete");
            }
            idle_iters += 1;
            // SAFETY: `IF=1` in idle loop; timer IRQ will wake/preempt.
            unsafe {
                core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack));
            }
        }
        // SAFETY: Workers completed; disable IF before final verification & halt.
        unsafe {
            core::arch::asm!("cli", options(nomem, nostack));
        }

        if KERNEL_THREADS.join(ta) != Ok(11) || KERNEL_THREADS.join(tb) != Ok(22) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 unexpected join code");
        }
        if WORKER_A_STAGE.load(AtOrd::Acquire) != 2 || WORKER_B_STAGE.load(AtOrd::Acquire) != 2 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 worker stages incomplete");
        }
        let stats = KERNEL_SCHEDULER.stats().expect("sched stats");
        if stats.context_switches < 3 || stats.timer_preemptions == 0 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 insufficient real switches");
        }
        // 3. Staged Process lifecycle + termination after Thread stop.
        let pid = WP08_PROCS.begin_create(1).expect("begin proc");
        WP08_PROCS.initialize_process(pid).expect("init proc");
        WP08_PROCS
            .attach_domain(&WP08_DOMAINS, pid, dom_b)
            .expect("attach dom_b");
        let tp = KERNEL_THREADS
            .allocate_thread(
                &WP08_DOMAINS,
                dom_b,
                Some(pid.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc proc thread");
        KERNEL_THREADS
            .initialize_thread(
                tp,
                KernelStackDescriptor {
                    bottom: bot_p,
                    top: top_p,
                    backing: None,
                },
                ferrum_thread_trampoline,
                user_dummy,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init proc thread");
        WP08_PROCS
            .attach_thread(&KERNEL_THREADS, pid, tp)
            .expect("attach proc thread");
        WP08_PROCS
            .commit_process(&WP08_DOMAINS, &KERNEL_THREADS, &KERNEL_SCHEDULER, pid)
            .expect("commit proc");

        let exit_status = WP08_PROCS
            .exit_process(
                &WP08_DOMAINS,
                &KERNEL_THREADS,
                &KERNEL_SCHEDULER,
                &WP08_REV,
                &[&WP08_WAITQ],
                pid,
                0,
            )
            .expect("exit proc");
        if exit_status.state != ProcessState::Exited || !exit_status.domains_reclaimed {
            emit_fatal_and_halt(EVENT_STAGE, b"wp08 process not exited/reclaimed");
        }
        emit_info(b"Wp08SchedVerified");
    }

    #[cfg(feature = "test-wp09-ipc")]
    {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use ferrum_kernel::arch::x86_64::context::ferrum_context_switch;
        use ferrum_kernel::cap::{
            CapScope, RIGHT_READ, ResourceAuditEffect, ResourceIdentity, ResourceKind,
            ResourceRights, RevocationAuthority, TransferCoordinator, TransferMode,
        };
        use ferrum_kernel::domain::{DomainKind, DomainManager};
        use ferrum_kernel::ipc::{
            CompletionOutcome, EndpointAuth, IPC_FLAG_HAS_CAP, IPC_MANAGER, IpcError, IpcMessage,
            IpcWaitCondition, IpcWaitResult, MAX_MESSAGES_PER_DIRECTION,
            MAX_OUTSTANDING_PER_SENDER,
        };
        use ferrum_kernel::proc::ProcessManager;
        use ferrum_kernel::sched::{KERNEL_SCHEDULER, KERNEL_THREADS};
        use ferrum_kernel::thread::{
            KernelStackDescriptor, ThreadAddressSpace, ThreadPriority, ThreadState,
        };

        #[repr(C, align(16))]
        struct Wp09Stack([u8; 16 * 1024]);

        static WP09_REV: RevocationAuthority = RevocationAuthority::new();
        static WP09_DOMAINS: DomainManager = DomainManager::new();
        static WP09_PROCS: ProcessManager = ProcessManager::new();
        static WP09_COORD: TransferCoordinator = TransferCoordinator::new();
        static mut WP09_STACK_A: Wp09Stack = Wp09Stack([0; 16 * 1024]);
        static mut WP09_STACK_B: Wp09Stack = Wp09Stack([0; 16 * 1024]);
        static WP09_STEP: AtomicUsize = AtomicUsize::new(0);

        KERNEL_SCHEDULER.init().expect("sched init");
        IPC_MANAGER.init_runtime().expect("ipc init_runtime");

        let pid_a = WP09_PROCS.begin_create(901).expect("pid_a");
        WP09_PROCS.initialize_process(pid_a).expect("init pid_a");
        let pid_b = WP09_PROCS.begin_create(902).expect("pid_b");
        WP09_PROCS.initialize_process(pid_b).expect("init pid_b");

        let dom_a = WP09_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_a");
        let dom_b = WP09_DOMAINS
            .create_domain(DomainKind::User, None)
            .expect("create dom_b");
        WP09_PROCS
            .attach_domain(&WP09_DOMAINS, pid_a, dom_a)
            .expect("attach dom_a");
        WP09_PROCS
            .attach_domain(&WP09_DOMAINS, pid_b, dom_b)
            .expect("attach dom_b");
        let pair = IPC_MANAGER
            .create_channel_pair(&WP09_DOMAINS, &WP09_REV, dom_a, dom_b)
            .expect("create channel pair");

        fn thread_a_fn(_arg: usize) -> i32 {
            WP09_STEP.fetch_add(1, Ordering::AcqRel);
            0
        }
        fn thread_b_fn(_arg: usize) -> i32 {
            WP09_STEP.fetch_add(10, Ordering::AcqRel);
            0
        }

        let init_stack = |stack_ptr: *mut u8| {
            let bot = stack_ptr as usize;
            KernelStackDescriptor {
                bottom: bot,
                top: bot + 16 * 1024,
                backing: None,
            }
        };

        let ta = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc ta");
        let tb = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_b,
                Some(pid_b.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc tb");
        let s_a = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_A.0).cast::<u8>() });
        let s_b = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_B.0).cast::<u8>() });
        KERNEL_THREADS
            .initialize_thread(
                ta,
                s_a,
                ferrum_thread_trampoline,
                thread_a_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init ta");
        KERNEL_THREADS
            .initialize_thread(
                tb,
                s_b,
                ferrum_thread_trampoline,
                thread_b_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init tb");
        KERNEL_THREADS.mark_ready(ta).expect("ready ta");
        KERNEL_THREADS.mark_ready(tb).expect("ready tb");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, ta)
            .expect("enq ta");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, tb)
            .expect("enq tb");

        // Run both Kernel-executed Domain threads via unified switch helper (`D6`).
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switching from bootstrap/idle stack into `ta` (which chains to `tb` and returns).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_STEP.load(Ordering::Acquire) != 11 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 threads did not execute");
        }

        // 1. Cross-Domain send_async + receive + Completion delivery.
        let lease_a = WP09_DOMAINS
            .lookup_lease(dom_a, pair.handle_a)
            .expect("lease_a");
        let lease_b = WP09_DOMAINS
            .lookup_lease(dom_b, pair.handle_b)
            .expect("lease_b");
        let auth_a = EndpointAuth {
            domain: dom_a,
            endpoint: pair.ep_a,
            handle: pair.handle_a,
            cap: pair.cap_a,
            lease: &lease_a,
        };
        let auth_b = EndpointAuth {
            domain: dom_b,
            endpoint: pair.ep_b,
            handle: pair.handle_b,
            cap: pair.cap_b,
            lease: &lease_b,
        };

        let msg1 = IpcMessage::from_slice(1, 0, 1001, b"hello-wp09").expect("msg1");
        let comp1 = IPC_MANAGER
            .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, ta, msg1, None)
            .expect("send1");
        if IPC_MANAGER.poll_completion(comp1).expect("poll1").is_some() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 comp1 premature");
        }
        let rec1 = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv1")
            .expect("some msg1");
        if rec1.payload_bytes() != b"hello-wp09" || rec1.header.correlation_id != 1001 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 payload mismatch");
        }
        if IPC_MANAGER.consume_completion(comp1).expect("consume1") != CompletionOutcome::Completed
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 comp1 not Completed");
        }

        // 2. Bounded queue backpressure & per-Thread fairness.
        let tc = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc tc");
        let td = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc td");
        let te = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_a,
                Some(pid_a.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc te");
        for i in 0..MAX_OUTSTANDING_PER_SENDER {
            let m = IpcMessage::from_slice(2, 0, i as u64, b"q").expect("qmsg");
            IPC_MANAGER
                .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, ta, m, None)
                .expect("send quota ta");
        }
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a,
            ta,
            IpcMessage::from_slice(2, 0, 99, b"x").unwrap(),
            None,
        ) != Err(IpcError::SenderQuotaExceeded)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 quota not enforced");
        }
        let other_senders = [tb, tc, td];
        for (s_idx, s_tid) in other_senders.iter().enumerate() {
            for i in 0..MAX_OUTSTANDING_PER_SENDER {
                let m = IpcMessage::from_slice(2, 0, ((s_idx + 1) * 10 + i as usize) as u64, b"q")
                    .expect("qmsg");
                IPC_MANAGER
                    .send_async(&WP09_DOMAINS, &WP09_REV, &auth_a, *s_tid, m, None)
                    .expect("send quota");
            }
        }
        let s5 = te;
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a,
            s5,
            IpcMessage::from_slice(2, 0, 100, b"x").unwrap(),
            None,
        ) != Err(IpcError::QueueFull)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 queue full not enforced");
        }
        for _ in 0..MAX_MESSAGES_PER_DIRECTION {
            let _ = IPC_MANAGER
                .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
                .expect("drain");
        }

        // 3. WaitQueue blocking & wakeup on Readable (real context switch while blocked).
        static WP09_WAIT_EP: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(0);
        static mut WP09_EP_B_COPY: Option<ferrum_kernel::ipc::EndpointId> = None;
        // SAFETY: single-core setup before spawning t_wait.
        unsafe {
            WP09_EP_B_COPY = Some(pair.ep_b);
        }
        fn thread_wait_fn(_arg: usize) -> i32 {
            // SAFETY: initialized before t_wait starts.
            let ep_b = unsafe { WP09_EP_B_COPY.expect("ep_b") };
            // `register_waiter` can publish this Thread as Blocked before returning its plan.
            // Disable timer IRQs before entering it, not after receiving the plan, so the
            // Blocked publication and the following FP/GPR switch are one atomic scheduling
            // transition from the perspective of interrupt-driven preemption.
            unsafe {
                core::arch::asm!("cli", options(nomem, nostack));
            }
            let wres = IPC_MANAGER
                .register_waiter(
                    &KERNEL_THREADS,
                    &KERNEL_SCHEDULER,
                    ep_b,
                    IpcWaitCondition::Readable,
                    0xCAFE,
                    None,
                )
                .expect("register_waiter");
            let IpcWaitResult::Blocked { plan, .. } = wres else {
                // No switch was prepared; restore the normal Kernel Thread IF=1 contract.
                unsafe {
                    core::arch::asm!("sti", options(nomem, nostack));
                }
                return -1;
            };
            WP09_WAIT_EP.store(1, Ordering::Release);
            // SAFETY: IF stayed clear from before waiter registration through Blocked publication
            // and the eager FP/GPR switch. The saved IF=0 context is resumed on wake.
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
                core::arch::asm!("sti", options(nomem, nostack));
            }
            WP09_WAIT_EP.store(2, Ordering::Release);
            0
        }

        let t_wait = KERNEL_THREADS
            .allocate_thread(
                &WP09_DOMAINS,
                dom_b,
                Some(pid_b.as_process_ref()),
                ThreadPriority::Normal,
            )
            .expect("alloc wait thread");
        let s_wait = init_stack(unsafe { core::ptr::addr_of_mut!(WP09_STACK_B.0).cast::<u8>() });
        KERNEL_THREADS
            .initialize_thread(
                t_wait,
                s_wait,
                ferrum_thread_trampoline,
                thread_wait_fn,
                0,
                ThreadAddressSpace::KernelOnly,
            )
            .expect("init wait thread");
        KERNEL_THREADS
            .mark_ready(t_wait)
            .expect("ready wait thread");
        KERNEL_SCHEDULER
            .enqueue_ready(&KERNEL_THREADS, t_wait)
            .expect("enq wait thread");
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switch to t_wait, which blocks on Readable and switches back (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_WAIT_EP.load(Ordering::Acquire) != 1
            || KERNEL_THREADS.thread_state(t_wait) != Ok(ThreadState::Blocked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 waiter did not block");
        }
        let comp_w = IPC_MANAGER
            .send_async_waking(
                &WP09_DOMAINS,
                &WP09_REV,
                &auth_a,
                ta,
                IpcMessage::from_slice(3, 0, 2002, b"wake").unwrap(),
                None,
                &KERNEL_THREADS,
                &KERNEL_SCHEDULER,
            )
            .expect("send wake");
        if let Ok(Some(plan)) =
            KERNEL_SCHEDULER.prepare_switch_plan(&KERNEL_THREADS, false, ThreadState::Ready)
        {
            // SAFETY: switch to woken t_wait, which completes and returns (`D6`).
            unsafe {
                ferrum_kernel::arch::x86_64::fpu::switch_fpu_state(
                    plan.prev_class,
                    plan.prev_fpu_ptr,
                    plan.next_class,
                    plan.next_fpu_ptr,
                );
                ferrum_context_switch(plan.prev_rsp_ptr, plan.next_rsp);
            }
        }
        if WP09_WAIT_EP.load(Ordering::Acquire) != 2 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 waiter did not wake");
        }
        let _ = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv wake")
            .expect("some wake");
        let _ = IPC_MANAGER.consume_completion(comp_w);

        // 4. Capability Move transfer + receiver-local Handle validation.
        let obj_res = ResourceIdentity::new(ResourceKind::MemoryObject, 0x9000, 1);
        let obj_rights = ResourceRights::new(
            ResourceKind::MemoryObject,
            RIGHT_READ | ferrum_kernel::cap::RIGHT_TRANSFER,
        )
        .unwrap();
        let (src_h, src_c) = WP09_DOMAINS
            .grant_root(&WP09_REV, dom_a, obj_res, obj_rights, CapScope::Full)
            .expect("grant obj");
        let src_l = WP09_DOMAINS.lookup_lease(dom_a, src_h).expect("src_lease");
        let comp_tx = IPC_MANAGER
            .send_with_transfer(
                &WP09_DOMAINS,
                &WP09_REV,
                &WP09_COORD,
                &auth_a,
                ta,
                dom_b,
                src_h,
                src_c,
                &src_l,
                TransferMode::Move,
                IpcMessage::from_slice(4, IPC_FLAG_HAS_CAP, 3003, b"cap").unwrap(),
                None,
            )
            .expect("send_with_transfer");
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, src_l);
        let deliv_tx = IPC_MANAGER
            .receive(&WP09_DOMAINS, &WP09_REV, &WP09_COORD, &auth_b)
            .expect("recv tx")
            .expect("some tx");
        let xfer = deliv_tx.transferred_cap.expect("transferred_cap");
        let dst_l = WP09_DOMAINS
            .lookup_lease(dom_b, xfer.handle)
            .expect("dst_lease");
        let mut audit = ResourceAuditEffect;
        let audited_id = WP09_DOMAINS
            .commit_effect(
                &WP09_REV,
                dom_b,
                xfer.handle,
                xfer.cap,
                &dst_l,
                obj_res,
                ResourceRights::new(ResourceKind::MemoryObject, RIGHT_READ).unwrap(),
                &CapScope::Full,
                &mut audit,
            )
            .expect("commit_effect on transferred cap");
        if audited_id != 0x9000 {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 transferred resource mismatch");
        }
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_b, dst_l);
        let _ = IPC_MANAGER.consume_completion(comp_tx);

        // 5. Peer loss + pending resolution + close_domain_endpoints.
        let comp_pl = IPC_MANAGER
            .send_async(
                &WP09_DOMAINS,
                &WP09_REV,
                &auth_a,
                ta,
                IpcMessage::from_slice(5, 0, 4004, b"pending").unwrap(),
                None,
            )
            .expect("send before close");
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, lease_a);
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_b, lease_b);
        let _ = IPC_MANAGER
            .close_endpoint(
                Some(&WP09_DOMAINS),
                Some(&WP09_COORD),
                Some(&WP09_REV),
                pair.ep_b,
            )
            .expect("close ep_b");
        if IPC_MANAGER.consume_completion(comp_pl).expect("consume pl")
            != CompletionOutcome::PeerLost
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 pending op not PeerLost");
        }
        let lease_a2 = WP09_DOMAINS
            .lookup_lease(dom_a, pair.handle_a)
            .expect("lease_a2");
        let auth_a2 = EndpointAuth {
            domain: dom_a,
            endpoint: pair.ep_a,
            handle: pair.handle_a,
            cap: pair.cap_a,
            lease: &lease_a2,
        };
        if IPC_MANAGER.send_async(
            &WP09_DOMAINS,
            &WP09_REV,
            &auth_a2,
            ta,
            IpcMessage::from_slice(5, 0, 4005, b"after").unwrap(),
            None,
        ) != Err(IpcError::EndpointClosed)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp09 send after close not rejected");
        }
        let _ = WP09_DOMAINS.release_lease(&WP09_REV, dom_a, lease_a2);
        let _ = IPC_MANAGER.close_domain_endpoints(
            Some(&WP09_DOMAINS),
            Some(&WP09_COORD),
            Some(&WP09_REV),
            dom_a,
        );
        emit_info(b"Wp09IpcVerified");
    }

    #[cfg(feature = "test-wp10-user")]
    {
        use ferrum_kernel::arch::x86_64::cpu::enable_syscall_msrs;
        use ferrum_kernel::arch::x86_64::cpu_local::install_wp10_cpu_local;
        use ferrum_kernel::arch::x86_64::gdt_tss::{KERNEL_TSS_SELECTOR, install_runtime_gdt};
        use ferrum_kernel::boot::published_contract;
        use ferrum_kernel::cap::{CapScope, RIGHT_USE, RIGHT_WRITE, ResourceKind, ResourceRights};
        use ferrum_kernel::domain::DomainKind;
        use ferrum_kernel::ipc::{EndpointAuth, IpcMessage};
        use ferrum_kernel::loader::{LoadUserParams, load_and_spawn_user_process};
        use ferrum_kernel::syscall::{
            ABI_VERSION_1, UserBootInfo, diagnostic_sink_identity, pack_cap_token,
            pack_handle_token,
        };
        use ferrum_kernel::thread::{KernelStackDescriptor, ThreadPriority, ThreadState};

        const TEST_KSTACK_SIZE: usize = 64 * 1024;
        #[repr(align(16))]
        struct TestStacks([[u8; TEST_KSTACK_SIZE]; 3]);
        static mut RING3_TEST_STACKS: TestStacks = TestStacks([[0u8; TEST_KSTACK_SIZE]; 3]);

        #[unsafe(naked)]
        unsafe extern "C" fn ring3_trampoline() -> ! {
            core::arch::naked_asm!("mov rdi, r13", "call r12", "cli", "hlt",);
        }

        // 1. Install 12-entry RUNTIME_GDT (Ring 3 selectors 0x53/0x5B), CpuLocal, and SYSCALL MSRs.
        if install_runtime_gdt().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 runtime gdt failed");
        }
        let init_kstack_top = unsafe {
            (core::ptr::addr_of!(RING3_TEST_STACKS.0[0]) as usize + TEST_KSTACK_SIZE) as u64
        };
        if install_wp10_cpu_local(KERNEL_TSS_SELECTOR, init_kstack_top).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 cpu local failed");
        }
        let fpu_snap = ferrum_kernel::arch::x86_64::fpu::init_bsp_fpu()
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp10 fpu init failed"));
        emit_fpu_status(&fpu_snap);
        let adm = match ferrum_kernel::arch::x86_64::fpu::check_user_admission() {
            Ok(a) => a,
            Err(_) => {
                emit_info(b"UserAdmissionDenied mode=None");
                terminal_halt();
            }
        };
        let lstar = _syscall_entry as *const () as usize as u64;
        if enable_syscall_msrs(lstar).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 syscall msrs failed");
        }

        // 2. Initialize real IPC manager, Scheduler, and peer Domain for cross-Domain IPC.
        if user_runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 ipc init failed");
        }
        if user_runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 sched init failed");
        }
        let peer_dom = user_runtime::DOMAINS
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer domain failed"));
        user_runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
        user_runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

        let (staged_phys, staged_len) = wp10_staged_elf
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 module not staged"));
        let contract = published_contract()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 no boot contract"));
        let hhdm = contract
            .hhdm_offset
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 no hhdm"));
        let elf_bytes = unsafe {
            core::slice::from_raw_parts((hhdm.saturating_add(staged_phys)) as *const u8, staged_len)
        };
        let mut accessor = HhdmPageAccessor {
            hhdm_offset: hhdm,
            phys_limit: contract.phys_addr_width.exclusive_limit(),
        };

        // Run 3 sequential Ring 3 phases on the same living Kernel (NO halt between phases!):
        //   phase 0: full ABI/UserCopy/IPC integration test ending in `SYS_THREAD_EXIT(42)`
        //   phase 1: deliberate Ring 3 `ud2` (`#UD`, vector 6) -> contained + Kernel continues
        //   phase 2: clean `SYS_PROC_EXIT(0)` -> hands back to Kernel -> `[INFO] Wp10UserVerified`
        for phase in 0u32..3u32 {
            let kstack_bottom =
                unsafe { core::ptr::addr_of!(RING3_TEST_STACKS.0[phase as usize]) as usize };
            let kstack_top = kstack_bottom + TEST_KSTACK_SIZE;
            let kstack = KernelStackDescriptor {
                bottom: kstack_bottom,
                top: kstack_top,
                backing: None,
            };
            let placeholder_binfo = UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: phase,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: 0,
            };
            let fpu_handle = allocate_user_fpu_state(hhdm, adm);
            let loaded = KERNEL_VMM
                .with_vmm(|vmm| {
                    KERNEL_PMM.with_allocator(|pmm| {
                        load_and_spawn_user_process(
                            pmm,
                            vmm,
                            &mut accessor,
                            &X86Tlb,
                            &user_runtime::DOMAINS,
                            &user_runtime::REVOCATION,
                            &user_runtime::PROCS,
                            &user_runtime::THREADS,
                            &user_runtime::SCHED,
                            LoadUserParams {
                                service_tag: 0x1010 + phase as u64,
                                elf_bytes,
                                hhdm_offset: hhdm,
                                kstack,
                                trampoline: ring3_trampoline,
                                user_enter: _user_thread_enter as *const () as usize,
                                priority: ThreadPriority::Normal,
                                boot_info: placeholder_binfo,
                                fpu_state: Some(fpu_handle),
                            },
                        )
                    })
                })
                .ok()
                .and_then(|r| r.ok())
                .and_then(|r| r.ok())
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 staged load failed"));

            let mut diag_h_raw = 0u64;
            let mut diag_c_raw = 0u64;
            let mut ep_h_raw = 0u64;
            let mut ep_c_raw = 0u64;
            let mut phase0_peer: Option<(
                ferrum_kernel::ipc::EndpointId,
                ferrum_kernel::cap::HandleToken,
                ferrum_kernel::cap::CapToken,
                ferrum_kernel::thread::ThreadId,
            )> = None;
            if phase == 0 {
                let diag_rights =
                    ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE)
                        .unwrap_or_else(|_| {
                            emit_fatal_and_halt(EVENT_STAGE, b"wp10 diag rights failed")
                        });
                let (diag_h, diag_c) = user_runtime::DOMAINS
                    .grant_root(
                        &user_runtime::REVOCATION,
                        loaded.domain,
                        diagnostic_sink_identity(),
                        diag_rights,
                        CapScope::Full,
                    )
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 grant diag failed")
                    });
                diag_h_raw = pack_handle_token(diag_h);
                diag_c_raw = pack_cap_token(diag_c);

                let pair = user_runtime::IPC
                    .create_channel_pair(
                        &user_runtime::DOMAINS,
                        &user_runtime::REVOCATION,
                        loaded.domain,
                        peer_dom,
                    )
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 channel pair failed")
                    });
                ep_h_raw = pack_handle_token(pair.handle_a);
                ep_c_raw = pack_cap_token(pair.cap_a);

                let peer_thread = user_runtime::THREADS
                    .allocate_thread(
                        &user_runtime::DOMAINS,
                        peer_dom,
                        None,
                        ThreadPriority::Normal,
                    )
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer thread failed")
                    });
                // Leave the channel EMPTY so phase 0 blocks inside `SYS_IPC_WAIT` first!
                phase0_peer = Some((pair.ep_b, pair.handle_b, pair.cap_b, peer_thread));
            }

            let as_pin = KERNEL_VMM
                .with_vmm(|vmm| vmm.pin_for_thread(&loaded.address_space))
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 pin as failed"));

            let binfo = UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: phase,
                diag_handle: diag_h_raw,
                diag_cap: diag_c_raw,
                ipc_ep_handle: ep_h_raw,
                ipc_ep_cap: ep_c_raw,
                heap_base: 0,
                reserved: 0,
            };
            let binfo_phys = KERNEL_VMM
                .with_vmm(|vmm| {
                    vmm.translate_software(&accessor, as_pin.root_phys(), loaded.boot_info_va)
                })
                .ok()
                .and_then(|r| r.ok())
                .map(|pte| pte.phys_addr())
                .unwrap_or_else(|| {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 translate bootinfo failed")
                });
            // SAFETY: `binfo_phys` is the newly mapped UserBootInfo frame.
            unsafe {
                core::ptr::write(
                    (hhdm.saturating_add(binfo_phys)) as *mut UserBootInfo,
                    binfo,
                );
            }
            // Single-core init before switching to this User Thread.
            // UserCopy derives the Thread's AddressSpaceRef directly from `THREADS` (no global pin!).
            user_runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
            user_runtime::PROC_SLOT.store(loaded.process.slot_idx() as u64, Ordering::Release);
            user_runtime::PROC_GEN.store(loaded.process.generation() as u64, Ordering::Release);
            user_runtime::ACTIVE.store(true, Ordering::Release);
            // Release the local diagnostic pin copy now that `loaded.thread` owns its own pin.
            let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));

            let plan = user_runtime::SCHED
                .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
                .ok()
                .flatten()
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 switch plan failed"));
            // SAFETY: Single-core switch through the unified Scheduler handoff path.
            unsafe {
                user_runtime::apply_switch_plan_and_switch(plan);
            }

            // For phase 0, the first return to `kernel_main` occurs when Ring 3 blocks inside
            // `SYS_IPC_WAIT` on the empty channel. Verify `Blocked`, wake via `send_async_waking`,
            // verify `Ready`, and resume the Thread through the same unified handoff path.
            if let Some((ep_b, h_b, c_b, peer_thread)) = phase0_peer {
                if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Blocked) {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 waiter not blocked");
                }
                emit_info(b"Wp10WaitBlocked");

                let peer_lease = user_runtime::DOMAINS
                    .lookup_lease(peer_dom, h_b)
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer lease failed")
                    });
                let peer_auth = EndpointAuth {
                    domain: peer_dom,
                    endpoint: ep_b,
                    handle: h_b,
                    cap: c_b,
                    lease: &peer_lease,
                };
                let seed_msg = IpcMessage::from_slice(1, 0, 0xCAFE, b"hello-from-peer")
                    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp10 seed msg failed"));
                if user_runtime::IPC
                    .send_async_waking(
                        &user_runtime::DOMAINS,
                        &user_runtime::REVOCATION,
                        &peer_auth,
                        peer_thread,
                        seed_msg,
                        None,
                        &user_runtime::THREADS,
                        &user_runtime::SCHED,
                    )
                    .is_err()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer send_waking failed");
                }
                let _ = user_runtime::DOMAINS.release_lease(
                    &user_runtime::REVOCATION,
                    peer_dom,
                    peer_lease,
                );
                if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Ready) {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 waiter not woken to ready");
                }
                emit_info(b"Wp10WaitWoken");

                let resume_plan = user_runtime::SCHED
                    .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 resume plan failed")
                    });
                // SAFETY: Resumes the woken User Thread through the unified handoff path.
                unsafe {
                    user_runtime::apply_switch_plan_and_switch(resume_plan);
                }

                // Second return to `kernel_main` in phase 0 occurs when Ring 3 blocks inside
                // `SYS_IPC_WAIT(cond=2, Completion)` on its pending `SYS_IPC_SEND`.
                // Receive the message from `peer_dom` AND wake the Completion waiter via the
                // production `wake_recv_completion_waiters` path!
                if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Blocked) {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp waiter not blocked");
                }
                emit_info(b"Wp10CompWaitBlocked");

                let peer_lease2 = user_runtime::DOMAINS
                    .lookup_lease(peer_dom, h_b)
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer lease2 failed")
                    });
                let peer_auth2 = EndpointAuth {
                    domain: peer_dom,
                    endpoint: ep_b,
                    handle: h_b,
                    cap: c_b,
                    lease: &peer_lease2,
                };
                match user_runtime::IPC.receive(
                    &user_runtime::DOMAINS,
                    &user_runtime::REVOCATION,
                    &user_runtime::COORD,
                    &peer_auth2,
                ) {
                    Ok(Some(msg)) if msg.payload_bytes() == b"from-ring3" => {}
                    _ => emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer recv failed"),
                }
                if user_runtime::IPC
                    .wake_recv_completion_waiters(
                        ep_b,
                        &user_runtime::THREADS,
                        &user_runtime::SCHED,
                    )
                    .is_err()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp wake failed");
                }
                let _ = user_runtime::DOMAINS.release_lease(
                    &user_runtime::REVOCATION,
                    peer_dom,
                    peer_lease2,
                );
                if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Ready) {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp waiter not woken to ready");
                }
                emit_info(b"Wp10CompWaitWoken");

                let resume_plan2 = user_runtime::SCHED
                    .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 resume plan2 failed")
                    });
                // SAFETY: Resumes the woken User Thread to observe Completed outcome and finish.
                unsafe {
                    user_runtime::apply_switch_plan_and_switch(resume_plan2);
                }
            }

            // Kernel execution CONTINUES right here after every User Thread exits or faults!
            let state = user_runtime::THREADS.thread_state(loaded.thread);
            let exit_code = user_runtime::USER_EXIT_CODE.load(Ordering::Acquire);
            if state != Ok(ThreadState::Exited) {
                emit_fatal_and_halt(EVENT_STAGE, b"wp10 thread not exited after handoff");
            }
            match phase {
                0 => {
                    if exit_code != 42 {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 phase0 unexpected exit code");
                    }
                    emit_info(b"Wp10ThreadExitContinued");
                }
                1 => {
                    if exit_code != (-1i32) as u64 {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 phase1 unexpected fault code");
                    }
                    emit_info(b"Wp10UserFaultContinued");
                }
                2 => {
                    if exit_code != 0 {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 phase2 unexpected proc exit code");
                    }
                    emit_info(b"Wp10UserVerified");
                }
                _ => unreachable!(),
            }
        }
    }

    // --- WP-13: Two-Thread XMM/YMM isolation (T-Q05) and #XM containment (T-Q06) ---
    #[cfg(feature = "test-wp13-fpu")]
    {
        use ferrum_kernel::arch::x86_64::cpu::enable_syscall_msrs;
        use ferrum_kernel::arch::x86_64::cpu_local::install_wp10_cpu_local;
        use ferrum_kernel::arch::x86_64::gdt_tss::{KERNEL_TSS_SELECTOR, install_runtime_gdt};
        use ferrum_kernel::boot::published_contract;
        use ferrum_kernel::domain::DomainKind;
        use ferrum_kernel::ipc::{EndpointAuth, IpcMessage};
        use ferrum_kernel::loader::{LoadUserParams, load_and_spawn_user_process};
        use ferrum_kernel::proc::ProcessState;
        use ferrum_kernel::syscall::{
            ABI_VERSION_1, UserBootInfo, pack_cap_token, pack_handle_token,
        };
        use ferrum_kernel::thread::{KernelStackDescriptor, ThreadPriority, ThreadState};

        const FPU_KSTACK_SIZE: usize = 64 * 1024;
        #[repr(align(16))]
        struct FpuTestStacks([[u8; FPU_KSTACK_SIZE]; 3]);
        static mut WP13_STACKS: FpuTestStacks = FpuTestStacks([[0u8; FPU_KSTACK_SIZE]; 3]);

        #[unsafe(naked)]
        unsafe extern "C" fn wp13_tramp() -> ! {
            core::arch::naked_asm!("mov rdi, r13", "call r12", "cli", "hlt",);
        }

        if install_runtime_gdt().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 gdt failed");
        }
        let init_top =
            unsafe { (core::ptr::addr_of!(WP13_STACKS.0[0]) as usize + FPU_KSTACK_SIZE) as u64 };
        if install_wp10_cpu_local(KERNEL_TSS_SELECTOR, init_top).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 cpu local failed");
        }
        let fpu_snap = ferrum_kernel::arch::x86_64::fpu::init_bsp_fpu()
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 fpu init failed"));
        emit_fpu_status(&fpu_snap);
        let adm = match ferrum_kernel::arch::x86_64::fpu::check_user_admission() {
            Ok(a) => a,
            Err(_) => {
                emit_info(b"UserAdmissionDenied mode=None");
                terminal_halt();
            }
        };

        // Live KernelFpuGuard runtime verification (IF=0, IF=1, nested rejection,
        // HardIRQ rejection, and hardware save/restore buffer checks).
        {
            use ferrum_kernel::arch::x86_64::fpu::{
                DEFAULT_MXCSR, DEFAULT_X87_FCW, FXSAVE_OFF_FCW, FXSAVE_OFF_MXCSR, FpuError,
                KernelFpuGuard, MAX_SUPPORTED_XSAVE_SIZE, SaveMode, XSAVE_OFF_XSTATE_BV,
                in_kernel_fpu, read_mxcsr_if_ready,
            };
            use ferrum_kernel::irq::interrupts_enabled;
            use ferrum_kernel::sync::{enter_hard_irq, preempt_count};

            #[repr(C, align(64))]
            struct GuardBuf([u8; MAX_SUPPORTED_XSAVE_SIZE]);
            let mut gbuf = GuardBuf([0x5Au8; MAX_SUPPORTED_XSAVE_SIZE]);
            let expected_mxcsr = DEFAULT_MXCSR & adm.mxcsr_mask;

            // Case 1: IF=0 entry with caller_fpu_ptr = None + nested rejection.
            if interrupts_enabled() || preempt_count() != 0 || in_kernel_fpu() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard precond failed");
            }
            {
                let _g1 = KernelFpuGuard::begin(None)
                    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard1 failed"));
                if interrupts_enabled() || preempt_count() != 1 || !in_kernel_fpu() {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard1 state invalid");
                }
                if KernelFpuGuard::begin(None).err() != Some(FpuError::ReentrantGuard)
                    || interrupts_enabled()
                    || preempt_count() != 1
                    || !in_kernel_fpu()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard1 nested failed");
                }
            }
            if interrupts_enabled() || preempt_count() != 0 || in_kernel_fpu() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard1 drop failed");
            }

            // Case 2: IF=0 entry with caller_fpu_ptr = Some(gbuf).
            {
                let _g2 = KernelFpuGuard::begin(Some(gbuf.0.as_mut_ptr()))
                    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 failed"));
                if interrupts_enabled() || preempt_count() != 1 || !in_kernel_fpu() {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 state invalid");
                }
                match adm.save_mode {
                    SaveMode::Fxsave => {
                        let fcw = u16::from_le_bytes([
                            gbuf.0[FXSAVE_OFF_FCW],
                            gbuf.0[FXSAVE_OFF_FCW + 1],
                        ]);
                        let mx = u32::from_le_bytes([
                            gbuf.0[FXSAVE_OFF_MXCSR],
                            gbuf.0[FXSAVE_OFF_MXCSR + 1],
                            gbuf.0[FXSAVE_OFF_MXCSR + 2],
                            gbuf.0[FXSAVE_OFF_MXCSR + 3],
                        ]);
                        if fcw != DEFAULT_X87_FCW || mx != expected_mxcsr {
                            emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 fxsave mismatch");
                        }
                    }
                    SaveMode::Xsave | SaveMode::Xsaveopt => {
                        let xbv = u64::from_le_bytes([
                            gbuf.0[XSAVE_OFF_XSTATE_BV],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 1],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 2],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 3],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 4],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 5],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 6],
                            gbuf.0[XSAVE_OFF_XSTATE_BV + 7],
                        ]);
                        if xbv == 0x5A5A_5A5A_5A5A_5A5A || (xbv & !adm.enabled_xcr0) != 0 {
                            emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 xsave hdr invalid");
                        }
                        if (xbv & 1) != 0 {
                            let fcw = u16::from_le_bytes([
                                gbuf.0[FXSAVE_OFF_FCW],
                                gbuf.0[FXSAVE_OFF_FCW + 1],
                            ]);
                            if fcw != DEFAULT_X87_FCW {
                                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 xsave fcw mismatch");
                            }
                        }
                        if (xbv & 2) != 0 {
                            let mx = u32::from_le_bytes([
                                gbuf.0[FXSAVE_OFF_MXCSR],
                                gbuf.0[FXSAVE_OFF_MXCSR + 1],
                                gbuf.0[FXSAVE_OFF_MXCSR + 2],
                                gbuf.0[FXSAVE_OFF_MXCSR + 3],
                            ]);
                            if mx != expected_mxcsr {
                                emit_fatal_and_halt(
                                    EVENT_STAGE,
                                    b"wp13 guard2 xsave mxcsr mismatch",
                                );
                            }
                        }
                    }
                    SaveMode::None => emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 none mode"),
                }
            }
            if interrupts_enabled()
                || preempt_count() != 0
                || in_kernel_fpu()
                || read_mxcsr_if_ready() != Some(expected_mxcsr)
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard2 drop failed");
            }

            // Case 3: IF=1 entry preserves IF=1 across body, nested rejection, and Drop.
            // Safe because KERNEL_SCHEDULER is inactive in test-wp13-fpu.
            // SAFETY: Single-core WP-13 test with KERNEL_SCHEDULER inactive.
            unsafe {
                core::arch::asm!("sti", options(nomem, nostack));
            }
            if !interrupts_enabled() || preempt_count() != 0 {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 sti failed");
            }
            {
                let _g3 = KernelFpuGuard::begin(Some(gbuf.0.as_mut_ptr()))
                    .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 failed"));
                if !interrupts_enabled() || preempt_count() != 1 || !in_kernel_fpu() {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 state invalid");
                }
                if KernelFpuGuard::begin(None).err() != Some(FpuError::ReentrantGuard)
                    || !interrupts_enabled()
                    || preempt_count() != 1
                    || !in_kernel_fpu()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 nested failed");
                }
            }
            if !interrupts_enabled() || preempt_count() != 0 || in_kernel_fpu() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 drop failed");
            }
            // SAFETY: Restore IF=0 for scheduler/switch execution.
            unsafe {
                core::arch::asm!("cli", options(nomem, nostack));
            }
            if interrupts_enabled() {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard3 cli failed");
            }

            // Case 4: HardIRQ rejection leaves preempt_count, IF, and in_kernel_fpu untouched.
            {
                let _irq = enter_hard_irq();
                if KernelFpuGuard::begin(None).err() != Some(FpuError::InvalidContext)
                    || preempt_count() != 0
                    || in_kernel_fpu()
                    || interrupts_enabled()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 guard4 irq failed");
                }
            }
            emit_info(b"Wp13KernelFpuGuardOk");
        }
        let lstar = _syscall_entry as *const () as usize as u64;
        if enable_syscall_msrs(lstar).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 syscall msrs failed");
        }
        if user_runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 ipc init failed");
        }
        if user_runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 sched init failed");
        }
        let peer_dom = user_runtime::DOMAINS
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 peer domain failed"));
        user_runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
        user_runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

        let (staged_phys, staged_len) = wp10_staged_elf
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 module not staged"));
        let contract = published_contract()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 no boot contract"));
        let hhdm = contract
            .hhdm_offset
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 no hhdm"));
        let elf_bytes = unsafe {
            core::slice::from_raw_parts((hhdm.saturating_add(staged_phys)) as *const u8, staged_len)
        };
        let mut accessor = HhdmPageAccessor {
            hhdm_offset: hhdm,
            phys_limit: contract.phys_addr_width.exclusive_limit(),
        };

        let spawn_mode = |idx: usize, flags: u32, tag: u64, accessor: &mut HhdmPageAccessor| {
            let kb = unsafe { core::ptr::addr_of!(WP13_STACKS.0[idx]) as usize };
            let kt = kb + FPU_KSTACK_SIZE;
            let fpu_h = allocate_user_fpu_state(hhdm, adm);
            let loaded = KERNEL_VMM
                .with_vmm(|vmm| {
                    KERNEL_PMM.with_allocator(|pmm| {
                        load_and_spawn_user_process(
                            pmm,
                            vmm,
                            accessor,
                            &X86Tlb,
                            &user_runtime::DOMAINS,
                            &user_runtime::REVOCATION,
                            &user_runtime::PROCS,
                            &user_runtime::THREADS,
                            &user_runtime::SCHED,
                            LoadUserParams {
                                service_tag: tag,
                                elf_bytes,
                                hhdm_offset: hhdm,
                                kstack: KernelStackDescriptor {
                                    bottom: kb,
                                    top: kt,
                                    backing: None,
                                },
                                trampoline: wp13_tramp,
                                user_enter: _user_thread_enter as *const () as usize,
                                priority: ThreadPriority::Normal,
                                boot_info: UserBootInfo {
                                    size: 64,
                                    version: ABI_VERSION_1,
                                    abi_version: ABI_VERSION_1,
                                    flags,
                                    diag_handle: 0,
                                    diag_cap: 0,
                                    ipc_ep_handle: 0,
                                    ipc_ep_cap: 0,
                                    heap_base: 0,
                                    reserved: u64::from(adm.has_avx_ready),
                                },
                                fpu_state: Some(fpu_h),
                            },
                        )
                    })
                })
                .ok()
                .and_then(|r| r.ok())
                .and_then(|r| r.ok())
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 load failed"));
            loaded
        };

        let write_binfo = |loaded: &ferrum_kernel::loader::LoadedUserProcess,
                           binfo: UserBootInfo,
                           accessor: &mut HhdmPageAccessor| {
            let as_pin = KERNEL_VMM
                .with_vmm(|vmm| vmm.pin_for_thread(&loaded.address_space))
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 pin failed"));
            let phys = KERNEL_VMM
                .with_vmm(|vmm| {
                    vmm.translate_software(accessor, as_pin.root_phys(), loaded.boot_info_va)
                })
                .ok()
                .and_then(|r| r.ok())
                .map(|p| p.phys_addr())
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 translate failed"));
            unsafe {
                core::ptr::write((hhdm.saturating_add(phys)) as *mut UserBootInfo, binfo);
            }
            let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));
        };

        let loaded_a = spawn_mode(0, 3, 0x1301, &mut accessor);
        let pair_a = user_runtime::IPC
            .create_channel_pair(
                &user_runtime::DOMAINS,
                &user_runtime::REVOCATION,
                loaded_a.domain,
                peer_dom,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 ch A failed"));
        let peer_ta = user_runtime::THREADS
            .allocate_thread(
                &user_runtime::DOMAINS,
                peer_dom,
                None,
                ThreadPriority::Normal,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 peer ta failed"));
        write_binfo(
            &loaded_a,
            UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 3,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: pack_handle_token(pair_a.handle_a),
                ipc_ep_cap: pack_cap_token(pair_a.cap_a),
                heap_base: 0,
                reserved: u64::from(adm.has_avx_ready),
            },
            &mut accessor,
        );

        let loaded_b = spawn_mode(1, 4, 0x1302, &mut accessor);
        let pair_b = user_runtime::IPC
            .create_channel_pair(
                &user_runtime::DOMAINS,
                &user_runtime::REVOCATION,
                loaded_b.domain,
                peer_dom,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 ch B failed"));
        let peer_tb = user_runtime::THREADS
            .allocate_thread(
                &user_runtime::DOMAINS,
                peer_dom,
                None,
                ThreadPriority::Normal,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 peer tb failed"));
        write_binfo(
            &loaded_b,
            UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 4,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: pack_handle_token(pair_b.handle_a),
                ipc_ep_cap: pack_cap_token(pair_b.cap_a),
                heap_base: 0,
                reserved: u64::from(adm.has_avx_ready),
            },
            &mut accessor,
        );

        // Both A and B are now Runnable concurrently!
        // Run A -> loads pattern A -> blocks on pair_a -> switches directly to B ->
        // B loads distinct pattern B -> blocks on pair_b -> returns to Kernel idle.
        user_runtime::ACTIVE.store(true, Ordering::Release);
        let plan1 = user_runtime::SCHED
            .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan1 failed"));
        unsafe {
            user_runtime::apply_switch_plan_and_switch(plan1);
        }
        if user_runtime::THREADS.thread_state(loaded_a.thread) != Ok(ThreadState::Blocked)
            || user_runtime::THREADS.thread_state(loaded_b.thread) != Ok(ThreadState::Blocked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 threads did not both block");
        }

        // Wake A and B; both resume in turn, verify their XMM/YMM patterns bit-for-bit, and exit 101/102.
        let wake_one = |ep: ferrum_kernel::ipc::EndpointId,
                        hb: ferrum_kernel::cap::HandleToken,
                        cb: ferrum_kernel::cap::CapToken,
                        pt: ferrum_kernel::thread::ThreadId| {
            let lease = user_runtime::DOMAINS
                .lookup_lease(peer_dom, hb)
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 wake lease failed"));
            let auth = EndpointAuth {
                domain: peer_dom,
                endpoint: ep,
                handle: hb,
                cap: cb,
                lease: &lease,
            };
            let msg = IpcMessage::from_slice(1, 0, 1, b"go")
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 wake msg failed"));
            if user_runtime::IPC
                .send_async_waking(
                    &user_runtime::DOMAINS,
                    &user_runtime::REVOCATION,
                    &auth,
                    pt,
                    msg,
                    None,
                    &user_runtime::THREADS,
                    &user_runtime::SCHED,
                )
                .is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 wake send failed");
            }
            let _ = user_runtime::DOMAINS.release_lease(&user_runtime::REVOCATION, peer_dom, lease);
        };
        wake_one(pair_a.ep_b, pair_a.handle_b, pair_a.cap_b, peer_ta);
        wake_one(pair_b.ep_b, pair_b.handle_b, pair_b.cap_b, peer_tb);
        let plan2 = user_runtime::SCHED
            .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan2 failed"));
        unsafe {
            user_runtime::apply_switch_plan_and_switch(plan2);
        }
        if user_runtime::THREADS.thread_state(loaded_a.thread) != Ok(ThreadState::Exited)
            || user_runtime::THREADS.thread_state(loaded_b.thread) != Ok(ThreadState::Exited)
            || user_runtime::THREADS.join(loaded_a.thread) != Ok(101)
            || user_runtime::THREADS.join(loaded_b.thread) != Ok(102)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 xmm/ymm isolation failed");
        }
        emit_info(b"Wp13TwoThreadIsolationOk");

        // Exercise Kernel-only Thread switch with FPU initialized (clean-init template restore).
        {
            const KTHR_STACK_SIZE: usize = 16 * 1024;
            #[repr(C, align(16))]
            struct KthrStack([u8; KTHR_STACK_SIZE]);
            static mut WP13_KTHR_STACK: KthrStack = KthrStack([0u8; KTHR_STACK_SIZE]);

            #[unsafe(naked)]
            unsafe extern "C" fn wp13_kthread_tramp() -> ! {
                core::arch::naked_asm!(
                    "mov rdi, r13",
                    "mov rsi, r14",
                    "mov rdx, r15",
                    "jmp {entry}",
                    entry = sym wp13_kthread_rust,
                );
            }
            extern "C" fn wp13_kthread_rust(arg: usize, slot_idx: usize, generation: usize) -> ! {
                if ferrum_kernel::irq::interrupts_enabled() {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread IF=1");
                }
                let expected_mx = ferrum_kernel::arch::x86_64::fpu::FPU_CPU_STATE
                    .snapshot_if_ready()
                    .map(|s| ferrum_kernel::arch::x86_64::fpu::DEFAULT_MXCSR & s.mxcsr_mask);
                if ferrum_kernel::arch::x86_64::fpu::read_mxcsr_if_ready() != expected_mx {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread bad mxcsr");
                }
                let tid =
                    ferrum_kernel::thread::ThreadId::from_raw(slot_idx as u16, generation as u32);
                let _ = user_runtime::THREADS.request_exit(tid, arg as i32);
                let _ = user_runtime::THREADS.finish_exit(tid);
                user_runtime::handoff_to_scheduler(ThreadState::Exited);
            }
            fn wp13_kthread_unused(_arg: usize) -> i32 {
                77
            }

            let kt_bot = unsafe { core::ptr::addr_of!(WP13_KTHR_STACK.0) as usize };
            let kt_top = kt_bot + KTHR_STACK_SIZE;
            let ktid = user_runtime::THREADS
                .allocate_thread(
                    &user_runtime::DOMAINS,
                    peer_dom,
                    None,
                    ThreadPriority::Normal,
                )
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread alloc failed"));
            user_runtime::THREADS
                .initialize_thread(
                    ktid,
                    KernelStackDescriptor {
                        bottom: kt_bot,
                        top: kt_top,
                        backing: None,
                    },
                    wp13_kthread_tramp,
                    wp13_kthread_unused,
                    77,
                    ferrum_kernel::thread::ThreadAddressSpace::KernelOnly,
                )
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread init failed"));
            if user_runtime::THREADS.mark_ready(ktid).is_err()
                || user_runtime::SCHED
                    .enqueue_ready(&user_runtime::THREADS, ktid)
                    .is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread enqueue failed");
            }
            let kplan = user_runtime::SCHED
                .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
                .ok()
                .flatten()
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread plan failed"));
            // SAFETY: IF=0, no locks held; exercises KernelOnly clean-init restore path.
            unsafe {
                user_runtime::apply_switch_plan_and_switch(kplan);
            }
            if user_runtime::THREADS.thread_state(ktid) != Ok(ThreadState::Exited)
                || user_runtime::THREADS.join(ktid) != Ok(77)
                || user_runtime::THREADS.reclaim_exited(ktid).is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread switch failed");
            }
            emit_info(b"Wp13KernelThreadSwitchOk");
        }

        // T-Q06: Deliberate Ring 3 `#XM` (vector 19) -> contained with FULL Process/Domain teardown (D5)!
        let loaded_c = spawn_mode(2, 5, 0x1303, &mut accessor);
        write_binfo(
            &loaded_c,
            UserBootInfo {
                size: 64,
                version: ABI_VERSION_1,
                abi_version: ABI_VERSION_1,
                flags: 5,
                diag_handle: 0,
                diag_cap: 0,
                ipc_ep_handle: 0,
                ipc_ep_cap: 0,
                heap_base: 0,
                reserved: u64::from(adm.has_avx_ready),
            },
            &mut accessor,
        );
        user_runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
        user_runtime::PROC_SLOT.store(loaded_c.process.slot_idx() as u64, Ordering::Release);
        user_runtime::PROC_GEN.store(loaded_c.process.generation() as u64, Ordering::Release);
        user_runtime::ACTIVE.store(true, Ordering::Release);
        let plan3 = user_runtime::SCHED
            .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan3 failed"));
        unsafe {
            user_runtime::apply_switch_plan_and_switch(plan3);
        }
        let pstatus = user_runtime::PROCS
            .exit_status(loaded_c.process)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 proc status failed"));
        let ts_c = user_runtime::THREADS.thread_state(loaded_c.thread);
        let ec_c = user_runtime::USER_EXIT_CODE.load(Ordering::Acquire);
        if ts_c != Ok(ThreadState::Exited)
            || ec_c != (-1i32) as u64
            || pstatus.state != ProcessState::Exited
            || !pstatus.domains_reclaimed
        {
            let mut dm = [0u8; 96];
            let p = b"wp13 #XM td ts_ok=";
            dm[..p.len()].copy_from_slice(p);
            let mut pos = p.len();
            dm[pos] = if ts_c == Ok(ThreadState::Exited) {
                b'1'
            } else {
                b'0'
            };
            pos += 1;
            let p2 = b" ec=";
            dm[pos..pos + p2.len()].copy_from_slice(p2);
            pos += p2.len();
            pos += format_u64_dec(ec_c, &mut dm[pos..]);
            let p3 = b" ps=";
            dm[pos..pos + p3.len()].copy_from_slice(p3);
            pos += p3.len();
            dm[pos] = match pstatus.state {
                ProcessState::Exited => b'E',
                ProcessState::Exiting => b'X',
                ProcessState::Ready => b'R',
                _ => b'?',
            };
            pos += 1;
            let p4 = b" dr=";
            dm[pos..pos + p4.len()].copy_from_slice(p4);
            pos += p4.len();
            dm[pos] = if pstatus.domains_reclaimed {
                b'1'
            } else {
                b'0'
            };
            pos += 1;
            emit_fatal_and_halt(EVENT_STAGE, &dm[..pos]);
        }
        emit_info(b"Wp13FaultTeardownOk");

        // Exercise live Thread reclamation + FpuStateHandle scrub-on-free + PMM accounting
        // for all 3 exited User Threads (`loaded_a`, `loaded_b`, `loaded_c`).
        for tid in [loaded_a.thread, loaded_b.thread, loaded_c.thread] {
            let rec = user_runtime::THREADS
                .reclaim_exited(tid)
                .unwrap_or_else(|_| {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp13 reclaim thread failed")
                });
            if let ferrum_kernel::thread::ThreadAddressSpace::User(pin) = rec.address_space {
                let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(pin));
            }
            let fh = rec.fpu_state.unwrap_or_else(|| {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 missing fpu on reclaim")
            });
            let fpu_ptr = fh.as_ptr();
            let ext = fh.scrub_and_into_extent();
            // Verify volatile zeroing cleared the entire state buffer before PMM return.
            let scrubbed = unsafe {
                core::slice::from_raw_parts(fpu_ptr, (ext.frame_count() as usize) * 4096)
                    .iter()
                    .all(|&b| b == 0)
            };
            if !scrubbed {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 fpu buffer not scrubbed");
            }
            let _ = KERNEL_PMM.with_allocator(|pmm| {
                pmm.reclaim_or_quarantine(ext, ferrum_kernel::pmm::ReclamationEvidence::uncertain())
            });
        }
        emit_info(b"Wp13ScrubReclaimOk");
        emit_info(b"Wp13FpuVerified");
    }

    // --- WP-11: Production Diagnostic Userspace Service automatic startup ---
    #[cfg(not(any(
        feature = "test-fault-ud2",
        feature = "test-fault-gp",
        feature = "test-fault-df",
        feature = "test-wp03-queue-overflow",
        feature = "test-wp03-storm",
        feature = "test-wp03-timer-fail",
        feature = "test-wp04-pmm",
        feature = "test-wp05-vmm",
        feature = "test-wp05-pf",
        feature = "test-wp05-nx",
        feature = "test-wp05-ro-write",
        feature = "test-wp06-sync",
        feature = "test-wp07-cap",
        feature = "test-wp08-sched",
        feature = "test-wp09-ipc",
        feature = "test-wp10-user",
        feature = "test-wp13-fpu",
    )))]
    {
        use ferrum_kernel::arch::x86_64::cpu::enable_syscall_msrs;
        use ferrum_kernel::arch::x86_64::cpu_local::install_wp10_cpu_local;
        use ferrum_kernel::arch::x86_64::gdt_tss::{KERNEL_TSS_SELECTOR, install_runtime_gdt};
        use ferrum_kernel::boot::published_contract;
        use ferrum_kernel::cap::{CapScope, RIGHT_USE, RIGHT_WRITE, ResourceKind, ResourceRights};
        use ferrum_kernel::diag::service_proto::{
            DIAG_OP_PROBE_DENIED, DIAG_OP_SHUTDOWN, DIAG_OP_WRITE, DIAG_PROTO_VERSION_1,
            DIAG_REQ_FLAG_NONE, DIAG_RESP_FLAG_EFFECT_COMMITTED, DIAG_STATUS_DENIED,
            DIAG_STATUS_OK, DIAG_STATUS_UNSUPPORTED, decode_diag_response_for_request,
            encode_diag_request,
        };
        use ferrum_kernel::domain::DomainKind;
        use ferrum_kernel::ipc::{EndpointAuth, IpcMessage};
        use ferrum_kernel::loader::{LoadUserParams, load_and_spawn_user_process};
        use ferrum_kernel::syscall::{
            ABI_VERSION_1, ERR_PERM_DENIED, MAX_ABI_INLINE_PAYLOAD, UserBootInfo,
            diagnostic_sink_identity, pack_cap_token, pack_handle_token,
        };
        use ferrum_kernel::thread::{KernelStackDescriptor, ThreadPriority, ThreadState};

        const SVC_KSTACK_SIZE: usize = 64 * 1024;
        #[repr(align(16))]
        struct SvcStack([u8; SVC_KSTACK_SIZE]);
        static mut WP11_SVC_KSTACK: SvcStack = SvcStack([0u8; SVC_KSTACK_SIZE]);

        #[unsafe(naked)]
        unsafe extern "C" fn svc_trampoline() -> ! {
            core::arch::naked_asm!("mov rdi, r13", "call r12", "cli", "hlt",);
        }

        emit_info(b"Wp11ServiceStarting");

        if install_runtime_gdt().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 runtime gdt failed");
        }
        let kstack_bottom = unsafe { core::ptr::addr_of!(WP11_SVC_KSTACK.0) as usize };
        let kstack_top = kstack_bottom + SVC_KSTACK_SIZE;
        if install_wp10_cpu_local(KERNEL_TSS_SELECTOR, kstack_top as u64).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 cpu local failed");
        }
        // WP-13: Initialize CPU FP/SIMD state and enforce central Ring 3 admission gate (D8)
        // BEFORE allocating any Process, Domain, AddressSpace, Thread, or FpuStateHandle.
        let fpu_snap = ferrum_kernel::arch::x86_64::fpu::init_bsp_fpu()
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 fpu init failed"));
        emit_fpu_status(&fpu_snap);
        let adm = match ferrum_kernel::arch::x86_64::fpu::check_user_admission() {
            Ok(a) => a,
            Err(_) => {
                // Reclaim/quarantine staged BootModule extent cleanly; stay Kernel-only.
                if let Some((staged_ext, _)) = wp11_staged_elf {
                    let _ = KERNEL_PMM.with_allocator(|pmm| {
                        pmm.reclaim_or_quarantine(
                            staged_ext,
                            ferrum_kernel::pmm::ReclamationEvidence::uncertain(),
                        )
                    });
                }
                emit_info(b"UserAdmissionDenied mode=None");
                terminal_halt();
            }
        };
        let lstar = _syscall_entry as *const () as usize as u64;
        if enable_syscall_msrs(lstar).is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 syscall msrs failed");
        }
        if user_runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 ipc init failed");
        }
        if user_runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 sched init failed");
        }
        let peer_dom = user_runtime::DOMAINS
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer domain failed"));
        user_runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
        user_runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

        let (staged_ext, staged_len) = wp11_staged_elf
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 module not staged"));
        let staged_phys = staged_ext.start_phys();
        let contract = published_contract()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 no boot contract"));
        let hhdm = contract
            .hhdm_offset
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 no hhdm"));
        let elf_bytes = unsafe {
            core::slice::from_raw_parts((hhdm.saturating_add(staged_phys)) as *const u8, staged_len)
        };
        let mut accessor = HhdmPageAccessor {
            hhdm_offset: hhdm,
            phys_limit: contract.phys_addr_width.exclusive_limit(),
        };

        let placeholder_binfo = UserBootInfo {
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
        let fpu_handle = allocate_user_fpu_state(hhdm, adm);
        let loaded = KERNEL_VMM
            .with_vmm(|vmm| {
                KERNEL_PMM.with_allocator(|pmm| {
                    load_and_spawn_user_process(
                        pmm,
                        vmm,
                        &mut accessor,
                        &X86Tlb,
                        &user_runtime::DOMAINS,
                        &user_runtime::REVOCATION,
                        &user_runtime::PROCS,
                        &user_runtime::THREADS,
                        &user_runtime::SCHED,
                        LoadUserParams {
                            service_tag: 0x1100,
                            elf_bytes,
                            hhdm_offset: hhdm,
                            kstack: KernelStackDescriptor {
                                bottom: kstack_bottom,
                                top: kstack_top,
                                backing: None,
                            },
                            trampoline: svc_trampoline,
                            user_enter: _user_thread_enter as *const () as usize,
                            priority: ThreadPriority::Normal,
                            boot_info: placeholder_binfo,
                            fpu_state: Some(fpu_handle),
                        },
                    )
                })
            })
            .ok()
            .and_then(|r| r.ok())
            .and_then(|r| r.ok())
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 staged load failed"));

        // Grant only the explicitly required DiagnosticSink Capability (USE | WRITE).
        let diag_rights =
            ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE)
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 diag rights failed"));
        let (diag_h, diag_c) = user_runtime::DOMAINS
            .grant_root(
                &user_runtime::REVOCATION,
                loaded.domain,
                diagnostic_sink_identity(),
                diag_rights,
                CapScope::Full,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 grant diag failed"));

        // Create explicit point-to-point IPC Channel connecting service and peer_dom.
        let pair = user_runtime::IPC
            .create_channel_pair(
                &user_runtime::DOMAINS,
                &user_runtime::REVOCATION,
                loaded.domain,
                peer_dom,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 channel pair failed"));
        let peer_thread = user_runtime::THREADS
            .allocate_thread(
                &user_runtime::DOMAINS,
                peer_dom,
                None,
                ThreadPriority::Normal,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer thread failed"));

        let as_pin = KERNEL_VMM
            .with_vmm(|vmm| vmm.pin_for_thread(&loaded.address_space))
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 pin as failed"));
        let binfo = UserBootInfo {
            size: 64,
            version: ABI_VERSION_1,
            abi_version: ABI_VERSION_1,
            flags: 0,
            diag_handle: pack_handle_token(diag_h),
            diag_cap: pack_cap_token(diag_c),
            ipc_ep_handle: pack_handle_token(pair.handle_a),
            ipc_ep_cap: pack_cap_token(pair.cap_a),
            heap_base: 0,
            reserved: 0,
        };
        let binfo_phys = KERNEL_VMM
            .with_vmm(|vmm| {
                vmm.translate_software(&accessor, as_pin.root_phys(), loaded.boot_info_va)
            })
            .ok()
            .and_then(|r| r.ok())
            .map(|pte| pte.phys_addr())
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 translate bootinfo failed"));
        unsafe {
            core::ptr::write(
                (hhdm.saturating_add(binfo_phys)) as *mut UserBootInfo,
                binfo,
            );
        }
        user_runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
        user_runtime::PROC_SLOT.store(loaded.process.slot_idx() as u64, Ordering::Release);
        user_runtime::PROC_GEN.store(loaded.process.generation() as u64, Ordering::Release);
        user_runtime::ACTIVE.store(true, Ordering::Release);
        let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));

        // Initial dispatch: service starts in Ring 3, writes startup marker via SYS_DIAG_WRITE,
        // and blocks inside SYS_IPC_WAIT(Readable) on the empty Channel.
        let init_plan = user_runtime::SCHED
            .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 switch plan failed"));
        unsafe {
            user_runtime::apply_switch_plan_and_switch(init_plan);
        }
        if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Blocked) {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 service not blocked waiting");
        }

        let exchange = |req_ver: u16,
                        req_op: u16,
                        req_flags: u16,
                        req_id: u32,
                        payload: &[u8]|
         -> ferrum_kernel::diag::service_proto::DiagResponseHeader {
            let mut req_buf = [0u8; MAX_ABI_INLINE_PAYLOAD];
            let req_len =
                encode_diag_request(req_ver, req_op, req_flags, req_id, payload, &mut req_buf)
                    .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 encode req failed"));

            let lease = user_runtime::DOMAINS
                .lookup_lease(peer_dom, pair.handle_b)
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer lease failed"));
            let auth = EndpointAuth {
                domain: peer_dom,
                endpoint: pair.ep_b,
                handle: pair.handle_b,
                cap: pair.cap_b,
                lease: &lease,
            };
            let msg = IpcMessage::from_slice(1, 0, req_id as u64, &req_buf[..req_len])
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 ipc msg failed"));
            if user_runtime::IPC
                .send_async_waking(
                    &user_runtime::DOMAINS,
                    &user_runtime::REVOCATION,
                    &auth,
                    peer_thread,
                    msg,
                    None,
                    &user_runtime::THREADS,
                    &user_runtime::SCHED,
                )
                .is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp11 send_waking failed");
            }
            let _ = user_runtime::DOMAINS.release_lease(&user_runtime::REVOCATION, peer_dom, lease);

            let plan = user_runtime::SCHED
                .prepare_switch_plan(&user_runtime::THREADS, false, ThreadState::Ready)
                .ok()
                .flatten()
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 resume plan failed"));
            unsafe {
                user_runtime::apply_switch_plan_and_switch(plan);
            }

            let lease2 = user_runtime::DOMAINS
                .lookup_lease(peer_dom, pair.handle_b)
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer lease2 failed"));
            let auth2 = EndpointAuth {
                domain: peer_dom,
                endpoint: pair.ep_b,
                handle: pair.handle_b,
                cap: pair.cap_b,
                lease: &lease2,
            };
            let resp_msg = match user_runtime::IPC.receive(
                &user_runtime::DOMAINS,
                &user_runtime::REVOCATION,
                &user_runtime::COORD,
                &auth2,
            ) {
                Ok(Some(m)) => m,
                _ => emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer recv resp failed"),
            };
            let _ = user_runtime::IPC.wake_recv_completion_waiters(
                pair.ep_b,
                &user_runtime::THREADS,
                &user_runtime::SCHED,
            );
            let _ =
                user_runtime::DOMAINS.release_lease(&user_runtime::REVOCATION, peer_dom, lease2);
            let expected_tag = (req_id as u64) | (1u64 << 32);
            if resp_msg.header.correlation_id != expected_tag {
                emit_fatal_and_halt(EVENT_STAGE, b"wp11 resp msg_tag mismatch");
            }
            decode_diag_response_for_request(resp_msg.payload_bytes(), req_op, req_id)
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 bad resp frame"))
        };

        // 1. Authorized Capability-protected diagnostic write.
        let r1 = exchange(
            DIAG_PROTO_VERSION_1,
            DIAG_OP_WRITE,
            DIAG_REQ_FLAG_NONE,
            1,
            b"wp11-diag-op-ok",
        );
        if r1.request_id != 1
            || r1.status != DIAG_STATUS_OK
            || (r1.flags & DIAG_RESP_FLAG_EFFECT_COMMITTED) == 0
            || r1.detail_code != 15
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 diag write resp invalid");
        }
        emit_info(b"Wp11DiagWriteOk");

        // 2. Negative authorization test: valid Handle with missing Capability (0) denied by Kernel.
        let r2 = exchange(
            DIAG_PROTO_VERSION_1,
            DIAG_OP_PROBE_DENIED,
            DIAG_REQ_FLAG_NONE,
            2,
            b"BAD",
        );
        if r2.request_id != 2
            || r2.status != DIAG_STATUS_DENIED
            || r2.detail_code != ERR_PERM_DENIED as u32
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 auth denied resp invalid");
        }
        emit_info(b"Wp11AuthDeniedOk");

        // 3. Unsupported protocol version rejected deterministically with structured response.
        let r3 = exchange(99, DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 3, b"x");
        if r3.request_id != 3 || r3.status != DIAG_STATUS_UNSUPPORTED {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 proto reject resp invalid");
        }
        emit_info(b"Wp11ProtocolRejectOk");

        // 4. Clean shutdown request -> service replies OK, emits exiting marker, calls SYS_PROC_EXIT(0).
        let r4 = exchange(
            DIAG_PROTO_VERSION_1,
            DIAG_OP_SHUTDOWN,
            DIAG_REQ_FLAG_NONE,
            4,
            b"",
        );
        if r4.request_id != 4 || r4.status != DIAG_STATUS_OK {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 shutdown resp invalid");
        }
        if user_runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Exited)
            || user_runtime::USER_EXIT_CODE.load(Ordering::Acquire) != 0
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 service did not exit cleanly");
        }
        emit_info(b"Wp11ServiceVerified");
    }

    #[allow(unreachable_code)]
    terminal_halt();
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    if let Some(loc) = info.location() {
        let mut msg = *b"kernel panic line=00000";
        let mut line = loc.line();
        for i in (18..23).rev() {
            msg[i] = b'0' + (line % 10) as u8;
            line /= 10;
        }
        emit_fatal_and_halt(EVENT_PANIC, &msg);
    }
    emit_fatal_and_halt(EVENT_PANIC, b"kernel panic");
}
