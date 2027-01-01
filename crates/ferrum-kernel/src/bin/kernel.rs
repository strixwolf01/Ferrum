// SPDX-License-Identifier: GPL-2.0-or-later
#![no_std]
#![no_main]

//! Thin freestanding x86_64 Kernel entry binary (`WP-02`–`WP-14`).
//!
//! Responsibilities kept here:
//! - crate-root soft-float `compile_error!` guard (WP-13 baseline);
//! - `global_asm!` inclusion of `entry.S`, `exceptions.S`, and `syscall.S`;
//! - `#[unsafe(no_mangle)]` FFI dispatchers invoked by assembly stubs;
//! - explicit, sequential boot initialization stages;
//! - `#[panic_handler]`.
//!
//! Runtime managers, serial diagnostics, and Ring 3 helpers live in `ferrum_kernel::runtime`.
//! All 18 QEMU `test-*` harnesses live in `kernel_tests/`.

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

#[cfg(any(
    feature = "test-wp15-console",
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
        feature = "test-wp10-user",
        feature = "test-wp13-fpu",
        feature = "test-wp14-platform",
    ))
))]
#[path = "kernel_tests/wp15.rs"]
mod kernel_shell;
mod kernel_tests;

use core::panic::PanicInfo;
use core::sync::atomic::Ordering;

use ferrum_kernel::diag::buffer::{EVENT_EXCEPTION, EVENT_PANIC, EVENT_STAGE, NMI_EMERGENCY};
use ferrum_kernel::init_state::{INIT_STATE, InitState};
use ferrum_kernel::irq::deferred::{DEFERRED_QUEUE, DeferredKind, DeferredWorkItem};
use ferrum_kernel::irq::pic::{DualPic, X86PicIo};
use ferrum_kernel::irq::storm::{STORM_DETECTOR, StormAction};
use ferrum_kernel::irq::{
    ActiveIrqController, IrqSource, VECTOR_APIC_ERROR, VECTOR_APIC_SPURIOUS, VECTOR_APIC_TIMER,
    VECTOR_IOAPIC_BASE, VECTOR_IOAPIC_END, VECTOR_TABLE, VectorTable, active_irq_controller,
    set_active_irq_controller,
};
use ferrum_kernel::platform::{
    AcpiError, ClosureAcpiReader, IoApic, LocalApic, MAX_IOAPICS, TscAssessment, X86Mmio32,
    X86PitCh2Io, assess_and_calibrate_tsc, calibrate_lapic_timer, discover_madt,
    init_and_mask_ioapic_set, probe_platform_cpu_caps, validate_xapic_caps,
};
use ferrum_kernel::pmm::KERNEL_PMM;
use ferrum_kernel::runtime::{
    self, copy_user_bytes, emit_fatal_and_halt, emit_info, format_u64_dec, init_early_serial,
    push_bytes, terminal_halt,
};
use ferrum_kernel::time::clock::{MONOTONIC_CLOCK, MonotonicInstant};
use ferrum_kernel::time::pit::{PIT_DEFAULT_HZ, PitTimer, X86PitIo};
use ferrum_kernel::vmm::fault::{PageFaultClass, classify_page_fault, read_cr2};
use ferrum_kernel::vmm::paging::X86Tlb;
use ferrum_kernel::vmm::{
    HhdmPageAccessor, KERNEL_MMIO_IOAPIC_VA, KERNEL_MMIO_LAPIC_VA, KERNEL_VMM, KernelLayoutInfo,
    MAX_DISCOVERED_MMIO, PAGE_SIZE, PlatformMmioRegion, VirtRange,
};

core::arch::global_asm!(include_str!("../arch/x86_64/entry.S"));
core::arch::global_asm!(include_str!("../arch/x86_64/exceptions.S"));
core::arch::global_asm!(include_str!("../syscall/syscall.S"));

unsafe extern "C" {
    fn _syscall_entry();
    fn _user_thread_enter(frame: *const ferrum_kernel::syscall::SyscallFrame) -> !;
}

static mut EARLY_PIC: DualPic<X86PicIo> = DualPic::new(X86PicIo);
static EARLY_PIT: PitTimer<X86PitIo> = PitTimer::new(X86PitIo);

#[cfg(any(
    feature = "test-wp10-user",
    feature = "test-wp13-fpu",
    feature = "test-wp15-console",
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
        feature = "test-wp14-platform",
        feature = "test-wp15-console",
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
    push_bytes(&mut msg, &mut pos, b"FpuReady mode=");
    push_bytes(&mut msg, &mut pos, mode_s);
    push_bytes(&mut msg, &mut pos, b" tier=");
    push_bytes(&mut msg, &mut pos, tier_s);
    push_bytes(&mut msg, &mut pos, b" xcr0=");
    pos += format_u64_dec(snap.enabled_xcr0, &mut msg[pos..]);
    push_bytes(&mut msg, &mut pos, b" sz=");
    pos += format_u64_dec(snap.xsave_area_size as u64, &mut msg[pos..]);
    push_bytes(&mut msg, &mut pos, b" amd=");
    push_bytes(
        &mut msg,
        &mut pos,
        if snap.needs_amd_fpu_ptr_clear {
            b"1"
        } else {
            b"0"
        },
    );
    push_bytes(&mut msg, &mut pos, b" avx=");
    push_bytes(
        &mut msg,
        &mut pos,
        if snap.has_avx_ready { b"1" } else { b"0" },
    );
    push_bytes(&mut msg, &mut pos, b" avx2=");
    push_bytes(
        &mut msg,
        &mut pos,
        if snap.has_avx2_ready { b"1" } else { b"0" },
    );
    emit_info(&msg[..pos]);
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
            let mut pos = 0usize;
            push_bytes(&mut msg, &mut pos, b"UserFaultContained vec=");
            pos += format_u64_dec(vector, &mut msg[pos..]);
            push_bytes(&mut msg, &mut pos, b" err=");
            pos += format_u64_dec(error_code, &mut msg[pos..]);
            if vector == 19
                && let Some(mxcsr) = ferrum_kernel::arch::x86_64::fpu::read_mxcsr_if_ready()
            {
                push_bytes(&mut msg, &mut pos, b" mxcsr=");
                pos += format_u64_dec((mxcsr & 0x3F) as u64, &mut msg[pos..]);
            }
            emit_info(&msg[..pos]);
            if let Some((dom, tid, pid, _)) = runtime::current_caller_from_cpu_local() {
                let caller = ferrum_kernel::syscall::SyscallCaller {
                    domain: dom,
                    thread: tid,
                    process: pid,
                    peer_domain: runtime::peer_domain(),
                };
                let mut sink = |s: &[u8]| emit_info(s);
                let mut mgrs = ferrum_kernel::syscall::SyscallManagers {
                    domains: &runtime::DOMAINS,
                    revocation: &runtime::REVOCATION,
                    coord: &runtime::COORD,
                    ipc: &runtime::IPC,
                    completions: &runtime::COMPLETIONS,
                    recv_recovery: &runtime::RECV_RECOVERY,
                    procs: &runtime::PROCS,
                    threads: &runtime::THREADS,
                    sched: &runtime::SCHED,
                    wait_queues: &[],
                    diag_sink: &mut sink,
                };
                // D5: Transition the faulting Running Thread to Exited (IF=0, never resumes)
                // before invoking authoritative Process/Domain/IPC/Completion/RecvRecovery teardown.
                let _ = runtime::THREADS.request_exit(tid, -1);
                let _ = runtime::THREADS.finish_exit(tid);
                ferrum_kernel::syscall::terminate_user_process(&caller, &mut mgrs, -1);
                runtime::USER_EXIT_CODE.store((-1i32) as u64, Ordering::Release);
                runtime::handoff_to_scheduler(ThreadState::Exited);
            }
            ferrum_exception_fatal(frame);
        }
        ExceptionDisposition::FatalKernel => ferrum_exception_fatal(frame),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_user_return_fatal(_frame: &ferrum_kernel::syscall::SyscallFrame) -> ! {
    emit_fatal_and_halt(EVENT_EXCEPTION, b"invalid user return frame");
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_syscall_dispatch(frame: &mut ferrum_kernel::syscall::SyscallFrame) -> u64 {
    use ferrum_kernel::sync::WaitOutcome;
    use ferrum_kernel::syscall::{
        ABI_OK, ERR_ALREADY_TERMINAL, ERR_INTERNAL, ERR_UNKNOWN_SYSCALL, ERR_WOULD_BLOCK,
        ReturnPath, SyscallCaller, SyscallFlow, SyscallManagers, classify_return_path,
        dispatch_syscall, sanitize_user_rflags,
    };
    use ferrum_kernel::thread::ThreadState;

    let (val, err) =
        if let Some((dom, tid, pid, user_cr3)) = runtime::current_caller_from_cpu_local() {
            let caller = SyscallCaller {
                domain: dom,
                thread: tid,
                process: pid,
                peer_domain: runtime::peer_domain(),
            };
            let mut diag_sink = |msg: &[u8]| emit_info(msg);
            let mut mgrs = SyscallManagers {
                domains: &runtime::DOMAINS,
                revocation: &runtime::REVOCATION,
                coord: &runtime::COORD,
                ipc: &runtime::IPC,
                completions: &runtime::COMPLETIONS,
                recv_recovery: &runtime::RECV_RECOVERY,
                procs: &runtime::PROCS,
                threads: &runtime::THREADS,
                sched: &runtime::SCHED,
                wait_queues: &[],
                diag_sink: &mut diag_sink,
            };
            let mut copy_in = |user_src: u64, dst: &mut [u8]| -> Result<(), u64> {
                copy_user_bytes(tid, user_cr3, user_src, dst.as_mut_ptr(), dst.len(), false)
            };
            let mut copy_out = |user_dst: u64, src: &[u8]| -> Result<(), u64> {
                copy_user_bytes(
                    tid,
                    user_cr3,
                    user_dst,
                    src.as_ptr() as *mut u8,
                    src.len(),
                    true,
                )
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
                    runtime::USER_EXIT_CODE.store(code as u64, Ordering::Release);
                    runtime::handoff_to_scheduler(ThreadState::Exited);
                }
                SyscallFlow::BlockSwitch { plan } => {
                    // SAFETY: Scheduler prepared full SwitchPlan with IF=0 and no locks held.
                    unsafe {
                        runtime::apply_switch_plan_and_switch(plan);
                    }
                    match runtime::THREADS.last_wait_outcome(caller.thread) {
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
    if matches!(path, ReturnPath::Iretq) {
        // WP-14 C3 fix: never pop unsanitized Ring-3 RFLAGS (DF/TF/AC/IOPL) via IRETQ.
        frame.user_rflags = sanitize_user_rflags(frame.user_rflags);
    }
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
    const HEX: &[u8; 16] = b"0123456789abcdef";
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
        let mut pos = 0usize;
        push_bytes(&mut msg, &mut pos, b"page fault class=");
        push_bytes(&mut msg, &mut pos, cls);
        push_bytes(&mut msg, &mut pos, b" vec=014 err=");
        let err = frame.error_code as u32;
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
    for i in 0..8 {
        msg[28 + i] = HEX[((err >> ((7 - i) * 4)) & 0xf) as usize];
    }
    emit_fatal_and_halt(EVENT_EXCEPTION, &msg);
}

fn emit_timer_tick(tick: u64, ns: u64) {
    let mut msg = [0u8; 64];
    let mut pos = 0usize;
    push_bytes(&mut msg, &mut pos, b"TimerTick tick=");
    pos += format_u64_dec(tick, &mut msg[pos..]);
    push_bytes(&mut msg, &mut pos, b" ns=");
    pos += format_u64_dec(ns, &mut msg[pos..]);
    emit_info(&msg[..pos]);
}

fn emit_pmm_ready(total_frames: u64, free_frames: u64) {
    let mut msg = [0u8; 64];
    let mut pos = 0usize;
    push_bytes(&mut msg, &mut pos, b"PmmReady frames=");
    pos += format_u64_dec(total_frames, &mut msg[pos..]);
    push_bytes(&mut msg, &mut pos, b" free=");
    pos += format_u64_dec(free_frames, &mut msg[pos..]);
    emit_info(&msg[..pos]);
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_irq_dispatch(frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame) {
    let _irq_ctx = ferrum_kernel::sync::enter_hard_irq();
    let vec = (frame.vector & 0xff) as u8;

    if active_irq_controller() == ActiveIrqController::Apic {
        // SAFETY: `KERNEL_MMIO_LAPIC_VA` is mapped UC before `ActiveIrqController::Apic` is set.
        let lapic = LocalApic::new(unsafe { X86Mmio32::new(KERNEL_MMIO_LAPIC_VA as usize) });
        if vec == VECTOR_APIC_SPURIOUS {
            // Architectural requirement (Intel SDM Vol. 3A §12.9): NO EOI on spurious vector.
            let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                kind: DeferredKind::SpuriousIrq,
                irq: vec,
                tick: 0,
                timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
                detail: vec as u64,
            });
            return;
        }
        if vec == VECTOR_APIC_ERROR {
            let esr = lapic.clear_and_read_esr();
            let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                kind: DeferredKind::SpuriousIrq,
                irq: vec,
                tick: 0,
                timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
                detail: esr as u64,
            });
            lapic.send_eoi();
            return;
        }
        if vec == VECTOR_APIC_TIMER && VECTOR_TABLE.owner_of_vector(vec) == IrqSource::LapicTimer {
            match STORM_DETECTOR.record_irq(0) {
                StormAction::ContainSource(_) => {
                    lapic.stop_timer();
                    let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                        kind: DeferredKind::StormContained,
                        irq: 0,
                        tick: MONOTONIC_CLOCK.ticks(),
                        timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
                        detail: vec as u64,
                    });
                    lapic.send_eoi();
                    return;
                }
                StormAction::AlreadyContained => {
                    lapic.send_eoi();
                    return;
                }
                StormAction::Allow => {}
            }
            let (tick, ns) = MONOTONIC_CLOCK.advance_tick();
            ferrum_kernel::sched::KERNEL_SCHEDULER.on_timer_tick_from_irq();
            let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                kind: DeferredKind::TimerTick,
                irq: 0,
                tick,
                timestamp_ns: ns,
                detail: vec as u64,
            });
            lapic.send_eoi();
            return;
        }
        if (VECTOR_IOAPIC_BASE..VECTOR_IOAPIC_END).contains(&vec) {
            lapic.send_eoi();
            return;
        }
        if VectorTable::vector_to_pic_irq(vec).is_some() {
            // Spurious legacy PIC vector while APIC active; acknowledge master safely.
            let _ = DEFERRED_QUEUE.enqueue_from_irq(DeferredWorkItem {
                kind: DeferredKind::SpuriousIrq,
                irq: vec,
                tick: 0,
                timestamp_ns: MONOTONIC_CLOCK.now().as_nanos(),
                detail: 0,
            });
        }
        return;
    }

    let Some(irq) = VectorTable::vector_to_pic_irq(vec) else {
        return;
    };
    // SAFETY: Single-core Kernel (`IF=0` inside Interrupt Gate); `EARLY_PIC` initialized before `sti`.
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
            // SAFETY: `IF=0`, no locks held, shared FP switch runs before GPR-only switch.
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
        Err(_) => {}
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_nmi_emergency(
    frame: &ferrum_kernel::arch::x86_64::idt::ExceptionFrame,
) -> ! {
    // NMI-safe emergency slot only: no normal locks, no serial polling, no GS.
    let _ = NMI_EMERGENCY.record_nmi(frame.rip, frame.rsp);
    terminal_halt();
}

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
    feature = "test-wp14-platform",
    feature = "test-wp15-console",
)))]
fn run_wp11_diag_service(wp11_staged_elf: Option<(ferrum_kernel::pmm::FrameExtentHandle, usize)>) {
    use ferrum_kernel::arch::x86_64::cpu::enable_syscall_msrs;
    use ferrum_kernel::arch::x86_64::cpu_local::install_wp10_cpu_local;
    use ferrum_kernel::arch::x86_64::gdt_tss::{KERNEL_TSS_SELECTOR, install_runtime_gdt};
    use ferrum_kernel::boot::published_contract;
    use ferrum_kernel::cap::{CapScope, RIGHT_USE, RIGHT_WRITE, ResourceKind, ResourceRights};
    use ferrum_kernel::diag::service_proto::{
        DIAG_OP_PROBE_DENIED, DIAG_OP_SHUTDOWN, DIAG_OP_WRITE, DIAG_PROTO_VERSION_1,
        DIAG_REQ_FLAG_NONE, DIAG_RESP_FLAG_EFFECT_COMMITTED, DIAG_STATUS_DENIED, DIAG_STATUS_OK,
        DIAG_STATUS_UNSUPPORTED, decode_diag_response_for_request, encode_diag_request,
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

    emit_info(b"Wp11ServiceStarting");

    if install_runtime_gdt().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 runtime gdt failed");
    }
    // SAFETY: Single-core BSP reading static stack base address without creating a reference.
    let kstack_bottom = unsafe { core::ptr::addr_of!(WP11_SVC_KSTACK.0) as usize };
    let kstack_top = kstack_bottom + SVC_KSTACK_SIZE;
    if install_wp10_cpu_local(KERNEL_TSS_SELECTOR, kstack_top as u64).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 cpu local failed");
    }
    let fpu_snap = ferrum_kernel::arch::x86_64::fpu::init_bsp_fpu()
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 fpu init failed"));
    emit_fpu_status(&fpu_snap);
    let adm = match ferrum_kernel::arch::x86_64::fpu::check_user_admission() {
        Ok(a) => a,
        Err(_) => {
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
    if runtime::IPC.init().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 ipc init failed");
    }
    if runtime::SCHED.init().is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 sched init failed");
    }
    let peer_dom = runtime::DOMAINS
        .create_domain(DomainKind::KernelWorker, None)
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer domain failed"));
    runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
    runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

    let (staged_ext, staged_len) = wp11_staged_elf
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 module not staged"));
    let contract = published_contract()
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 no boot contract"));
    let hhdm = contract
        .hhdm_offset
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 no hhdm"));
    let staged_va = hhdm
        .checked_add(staged_ext.start_phys())
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 staged va overflow"));
    // SAFETY: `staged_ext` is exclusively owned PMM RAM mapped in HHDM and sized `>= staged_len`.
    let elf_bytes = unsafe { core::slice::from_raw_parts(staged_va as *const u8, staged_len) };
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
    let fpu_handle = runtime::allocate_user_fpu_state(hhdm, adm);
    let loaded = KERNEL_VMM
        .with_vmm(|vmm| {
            KERNEL_PMM.with_allocator(|pmm| {
                load_and_spawn_user_process(
                    pmm,
                    vmm,
                    &mut accessor,
                    &X86Tlb,
                    &runtime::DOMAINS,
                    &runtime::REVOCATION,
                    &runtime::PROCS,
                    &runtime::THREADS,
                    &runtime::SCHED,
                    LoadUserParams {
                        service_tag: 0x1100,
                        elf_bytes,
                        hhdm_offset: hhdm,
                        kstack: KernelStackDescriptor {
                            bottom: kstack_bottom,
                            top: kstack_top,
                            backing: None,
                        },
                        trampoline: runtime::ring3_trampoline,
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

    let diag_rights = ResourceRights::new(ResourceKind::DiagnosticSink, RIGHT_USE | RIGHT_WRITE)
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 diag rights failed"));
    let (diag_h, diag_c) = runtime::DOMAINS
        .grant_root(
            &runtime::REVOCATION,
            loaded.domain,
            diagnostic_sink_identity(),
            diag_rights,
            CapScope::Full,
        )
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 grant diag failed"));
    let pair = runtime::IPC
        .create_channel_pair(
            &runtime::DOMAINS,
            &runtime::REVOCATION,
            loaded.domain,
            peer_dom,
        )
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 channel pair failed"));
    let peer_thread = runtime::THREADS
        .allocate_thread(&runtime::DOMAINS, peer_dom, None, ThreadPriority::Normal)
        .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer thread failed"));

    runtime::write_user_boot_info(
        &loaded,
        &accessor,
        hhdm,
        UserBootInfo {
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
        },
    );
    runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
    runtime::PROC_SLOT.store(loaded.process.slot_idx() as u64, Ordering::Release);
    runtime::PROC_GEN.store(loaded.process.generation() as u64, Ordering::Release);
    runtime::ACTIVE.store(true, Ordering::Release);

    let init_plan = runtime::SCHED
        .prepare_switch_plan(&runtime::THREADS, false, ThreadState::Ready)
        .ok()
        .flatten()
        .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 switch plan failed"));
    // SAFETY: Single-core dispatch with `IF=0` and no locks held.
    unsafe {
        runtime::apply_switch_plan_and_switch(init_plan);
    }
    if runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Blocked) {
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

        let lease = runtime::DOMAINS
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
        if runtime::IPC
            .send_async_waking(
                &runtime::DOMAINS,
                &runtime::REVOCATION,
                &auth,
                peer_thread,
                msg,
                None,
                &runtime::THREADS,
                &runtime::SCHED,
            )
            .is_err()
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 send_waking failed");
        }
        let _ = runtime::DOMAINS.release_lease(&runtime::REVOCATION, peer_dom, lease);

        let plan = runtime::SCHED
            .prepare_switch_plan(&runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 resume plan failed"));
        // SAFETY: Single-core dispatch with `IF=0` and no locks held.
        unsafe {
            runtime::apply_switch_plan_and_switch(plan);
        }

        let lease2 = runtime::DOMAINS
            .lookup_lease(peer_dom, pair.handle_b)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer lease2 failed"));
        let auth2 = EndpointAuth {
            domain: peer_dom,
            endpoint: pair.ep_b,
            handle: pair.handle_b,
            cap: pair.cap_b,
            lease: &lease2,
        };
        let resp_msg = match runtime::IPC.receive(
            &runtime::DOMAINS,
            &runtime::REVOCATION,
            &runtime::COORD,
            &auth2,
        ) {
            Ok(Some(m)) => m,
            _ => emit_fatal_and_halt(EVENT_STAGE, b"wp11 peer recv resp failed"),
        };
        let _ = runtime::IPC.wake_recv_completion_waiters(
            pair.ep_b,
            &runtime::THREADS,
            &runtime::SCHED,
        );
        let _ = runtime::DOMAINS.release_lease(&runtime::REVOCATION, peer_dom, lease2);
        let expected_tag = (req_id as u64) | (1u64 << 32);
        if resp_msg.header.correlation_id != expected_tag {
            emit_fatal_and_halt(EVENT_STAGE, b"wp11 resp msg_tag mismatch");
        }
        decode_diag_response_for_request(resp_msg.payload_bytes(), req_op, req_id)
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp11 bad resp frame"))
    };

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

    let r3 = exchange(99, DIAG_OP_WRITE, DIAG_REQ_FLAG_NONE, 3, b"x");
    if r3.request_id != 3 || r3.status != DIAG_STATUS_UNSUPPORTED {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 proto reject resp invalid");
    }
    emit_info(b"Wp11ProtocolRejectOk");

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
    if runtime::THREADS.thread_state(loaded.thread) != Ok(ThreadState::Exited)
        || runtime::USER_EXIT_CODE.load(Ordering::Acquire) != 0
    {
        emit_fatal_and_halt(EVENT_STAGE, b"wp11 service did not exit cleanly");
    }
    emit_info(b"Wp11ServiceVerified");
}

#[unsafe(no_mangle)]
pub extern "C" fn ferrum_kernel_entry() -> ! {
    // Stage 1: Early serial diagnostics and Boot Contract validation.
    init_early_serial();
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

    // Stage 2: CPU validation, NX activation, GDT/TSS, boot GS, and final 256-entry IDT.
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

    // Stage 3: Legacy 8259A PIC/PIT initialization & WP-03 progress verification (retained as fallback).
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

    // SAFETY: Final 256-entry IDT, masked PIC except IRQ0, and PIT are active.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }

    #[cfg(feature = "test-wp03-storm")]
    {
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

    // Stage 4: PMM initialization.
    // SAFETY: Single-core Kernel; disable maskable interrupts before PMM/VMM/platform init.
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

    // Stage 5: Kernel layout, WP-14 pre-VMM ACPI/MADT discovery (honoring TLB-004),
    // BootModule staging, and VMM activation with UC MMIO mappings.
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

    let want_apic = kernel_tests::ACTIVE_TEST_FEATURES == 0 || cfg!(feature = "test-wp14-platform");
    let platform_caps = probe_platform_cpu_caps();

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
        feature = "test-wp14-platform",
        feature = "test-wp15-console",
    )))]
    let wp11_staged_elf: Option<(ferrum_kernel::pmm::FrameExtentHandle, usize)> =
        Some(runtime::stage_boot_module(
            contract,
            hhdm_offset,
            b"diag-service.elf",
            b"diag-service",
            b"wp11 module not found",
        ));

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
        feature = "test-wp14-platform",
        feature = "test-wp15-console",
    )))]
    let wp15_prod_shell_elf: Option<(ferrum_kernel::pmm::FrameExtentHandle, usize)> =
        if runtime::cmdline_contains(contract, b"ferrum.shell=1") {
            Some(runtime::stage_boot_module(
                contract,
                hhdm_offset,
                b"ferrum-shell.elf",
                b"ferrum-shell",
                b"wp15 shell module not found",
            ))
        } else {
            None
        };

    #[cfg(feature = "test-wp15-console")]
    let wp15_test_shell_elf = runtime::stage_boot_module(
        contract,
        hhdm_offset,
        b"ferrum-shell.elf",
        b"ferrum-shell",
        b"wp15 shell module not found",
    );

    #[cfg(any(feature = "test-wp10-user", feature = "test-wp13-fpu"))]
    let wp10_staged_elf: Option<(u64, usize)> = {
        let (ext, len) = runtime::stage_boot_module(
            contract,
            hhdm_offset,
            b"ring3-integration-test.elf",
            b"ring3-integration-test",
            b"wp10 module not found",
        );
        Some((ext.start_phys(), len))
    };

    // WP-15: Validate & reconcile optional normalized FramebufferInfo before VMM activation.
    // Failure disables GOP locally without affecting Serial, Boot Contract, or VMM.
    let validated_fb = ferrum_kernel::console::validate_and_reconcile_framebuffer(contract).ok();
    let fb_static_mmio = validated_fb.map(|fb| {
        [PlatformMmioRegion {
            virt_base: ferrum_kernel::vmm::KERNEL_MMIO_FB_VA,
            phys_base: fb.mapped_phys_start,
            page_count: fb.mapped_page_count,
        }]
    });
    let mut hhdm_mem = HhdmPageAccessor {
        hhdm_offset,
        phys_limit: contract.phys_addr_width.exclusive_limit(),
    };
    let hw_tlb = X86Tlb;
    type PhysReader<'a> =
        &'a mut dyn FnMut(u64, &mut [u8]) -> Result<(), ferrum_kernel::vmm::VmmError>;
    let discover_madt_mmio = |read_phys: PhysReader<'_>| {
        let empty = PlatformMmioRegion {
            virt_base: 0,
            phys_base: 0,
            page_count: 0,
        };
        let mut mmio_buf = [empty; MAX_DISCOVERED_MMIO];
        if !want_apic {
            return (None, mmio_buf, 0);
        }
        let Some(fw) = contract.firmware else {
            return (None, mmio_buf, 0);
        };
        let mut reader = ClosureAcpiReader(|pa: u64, dst: &mut [u8]| {
            read_phys(pa, dst).map_err(|_| AcpiError::UnmappedTable)
        });
        let Ok(madt) = discover_madt(&mut reader, fw.phys_addr, contract.phys_addr_width) else {
            return (None, mmio_buf, 0);
        };
        if validate_xapic_caps(&platform_caps, madt.lapic_phys_addr).is_err() {
            return (None, mmio_buf, 0);
        }
        if madt.ioapic_count == 0 || madt.ioapic_count > MAX_IOAPICS {
            return (None, mmio_buf, 0);
        }
        mmio_buf[0] = PlatformMmioRegion {
            virt_base: KERNEL_MMIO_LAPIC_VA,
            phys_base: madt.lapic_phys_addr,
            page_count: 1,
        };
        for idx in 0..madt.ioapic_count {
            let Some(ioapic) = madt.ioapics[idx] else {
                return (None, mmio_buf, 0);
            };
            if madt.ioapics[..idx]
                .iter()
                .flatten()
                .any(|previous| previous.phys_addr == ioapic.phys_addr)
            {
                return (None, mmio_buf, 0);
            }
            mmio_buf[idx + 1] = PlatformMmioRegion {
                virt_base: KERNEL_MMIO_IOAPIC_VA + (idx as u64) * PAGE_SIZE,
                phys_base: ioapic.phys_addr,
                page_count: 1,
            };
        }
        (Some(madt), mmio_buf, madt.ioapic_count + 1)
    };

    let (madt_opt, mapped_fb) = match fb_static_mmio.as_ref() {
        Some(fb_slice) => match KERNEL_VMM.init_kernel_space_with_discovery(
            &mut hhdm_mem,
            &hw_tlb,
            contract,
            layout,
            cpu_caps.nx_enabled,
            cpu_caps.wp_enabled,
            fb_slice.as_slice(),
            discover_madt_mmio,
        ) {
            Ok((_vmm_stats, madt)) => (madt, validated_fb),
            Err(_) => {
                // GOP mapping failed: retry cleanly without framebuffer MMIO so Serial/boot survive.
                emit_info(b"GopMapFailedDisabled");
                let Ok((_vmm_stats, madt)) = KERNEL_VMM.init_kernel_space_with_discovery(
                    &mut hhdm_mem,
                    &hw_tlb,
                    contract,
                    layout,
                    cpu_caps.nx_enabled,
                    cpu_caps.wp_enabled,
                    &[],
                    discover_madt_mmio,
                ) else {
                    emit_fatal_and_halt(EVENT_STAGE, b"vmm kernel space init failed");
                };
                (madt, None)
            }
        },
        None => {
            let Ok((_vmm_stats, madt)) = KERNEL_VMM.init_kernel_space_with_discovery(
                &mut hhdm_mem,
                &hw_tlb,
                contract,
                layout,
                cpu_caps.nx_enabled,
                cpu_caps.wp_enabled,
                &[],
                discover_madt_mmio,
            ) else {
                emit_fatal_and_halt(EVENT_STAGE, b"vmm kernel space init failed");
            };
            (madt, None)
        }
    };
    if madt_opt.is_some() {
        emit_info(b"AcpiMadtValidated");
    }
    if INIT_STATE.advance(InitState::VmmReady).is_err() {
        emit_fatal_and_halt(EVENT_STAGE, b"vmm state failed");
    }
    emit_info(b"VmmReady");

    // Stage 6 (WP-14): Single-core LAPIC/IOAPIC/TSC/APIC timer cutover with PIC/PIT fallback.
    #[cfg(feature = "test-wp14-platform")]
    let (mut wp14_ioapic_entries, mut wp14_ioapic_gsi_bases, mut wp14_ioapic_count, mut wp14_tsc) = (
        [0u8; MAX_IOAPICS],
        [0u32; MAX_IOAPICS],
        0u8,
        TscAssessment::NonInvariantFallback,
    );
    let mut wp14_ticks = 0u64;
    if want_apic {
        let pit_ch2 = X86PitCh2Io;
        if let Some(ref madt) = madt_opt {
            let mut ioapic_gsi_bases = [0u32; MAX_IOAPICS];
            let mut ioapics: [Option<IoApic<X86Mmio32>>; MAX_IOAPICS] =
                core::array::from_fn(|idx| {
                    if idx < madt.ioapic_count {
                        let Some(ioapic_entry) = madt.ioapics[idx] else {
                            emit_fatal_and_halt(EVENT_STAGE, b"missing MADT I/O APIC entry");
                        };
                        ioapic_gsi_bases[idx] = ioapic_entry.gsi_base;
                        let ioapic_va = KERNEL_MMIO_IOAPIC_VA + (idx as u64) * PAGE_SIZE;
                        // SAFETY: Every MADT I/O APIC page was mapped UC and supervisor-only before `VmmReady`.
                        Some(IoApic::new(
                            unsafe { X86Mmio32::new(ioapic_va as usize) },
                            ioapic_entry.gsi_base,
                        ))
                    } else {
                        None
                    }
                });
            // Initialization masks every present controller; range validation runs only after
            // all controllers are initialized. Any failure blocks APIC cutover.
            let ioapic_entry_counts = match init_and_mask_ioapic_set(&mut ioapics) {
                Ok(counts) => counts,
                Err(_) => emit_fatal_and_halt(
                    EVENT_STAGE,
                    b"ioapic initialization or GSI range validation failed",
                ),
            };
            let ioapic_total_entries = ioapic_entry_counts
                .iter()
                .fold(0u16, |total, entries| total + (*entries as u16));
            #[cfg(feature = "test-wp14-platform")]
            {
                wp14_ioapic_entries = ioapic_entry_counts;
                wp14_ioapic_gsi_bases = ioapic_gsi_bases;
                wp14_ioapic_count = madt.ioapic_count as u8;
            }
            // SAFETY: `madt_opt` is `Some` only when `init_kernel_space_with_discovery` mapped
            // `KERNEL_MMIO_LAPIC_VA` (1 page) UC and supervisor-only to `madt.lapic_phys_addr`
            // before `VmmReady`, and that kernel mapping remains live for the kernel's lifetime.
            let lapic = LocalApic::new(unsafe { X86Mmio32::new(KERNEL_MMIO_LAPIC_VA as usize) });
            let lapic_init_res = lapic.init(VECTOR_APIC_SPURIOUS, VECTOR_APIC_ERROR);
            if lapic_init_res.is_ok() {
                lapic.configure_nmi_entries(
                    &madt.nmis[..madt.nmi_count],
                    &madt.lapics[..madt.lapic_count],
                );
            }
            let cal_res = calibrate_lapic_timer(&lapic, &pit_ch2);
            let tsc_res = assess_and_calibrate_tsc(&platform_caps, &pit_ch2);
            #[cfg(feature = "test-wp14-platform")]
            {
                wp14_tsc = tsc_res;
            }
            if lapic_init_res.is_ok()
                && let Ok(initial_count) = cal_res
                && VECTOR_TABLE
                    .bind_external_vector(VECTOR_APIC_TIMER, IrqSource::LapicTimer)
                    .is_ok()
                && VECTOR_TABLE
                    .bind_external_vector(VECTOR_APIC_ERROR, IrqSource::LapicError)
                    .is_ok()
                && VECTOR_TABLE
                    .bind_external_vector(VECTOR_APIC_SPURIOUS, IrqSource::LapicSpurious)
                    .is_ok()
                && lapic
                    .arm_timer_periodic(VECTOR_APIC_TIMER, initial_count)
                    .is_ok()
                && // SAFETY: Single-core boot (`IF=0`), mask all 16 PIC lines (incl. cascade IRQ2) only after APIC setup succeeds.
                unsafe { (*core::ptr::addr_of_mut!(EARLY_PIC)).mask_all_including_cascade() }
                    .is_ok()
            {
                match tsc_res {
                    TscAssessment::InvariantCrystal { hz }
                    | TscAssessment::InvariantPitCalibrated { hz } => {
                        let base_tsc = ferrum_kernel::platform::PitCh2Io::read_tsc(&pit_ch2);
                        MONOTONIC_CLOCK.configure_invariant_tsc(hz, base_tsc);
                    }
                    _ => {}
                }
                while DEFERRED_QUEUE.drain_one().is_some() {}
                set_active_irq_controller(ActiveIrqController::Apic);
                let mut msg = [0u8; 64];
                let mut pos = 0usize;
                push_bytes(&mut msg, &mut pos, b"ApicReady id=");
                pos += format_u64_dec(lapic.read_id() as u64, &mut msg[pos..]);
                push_bytes(&mut msg, &mut pos, b" ioapic_rtes=");
                pos += format_u64_dec(ioapic_total_entries as u64, &mut msg[pos..]);
                emit_info(&msg[..pos]);
                let mut cmsg = [0u8; 64];
                let mut cpos = 0usize;
                push_bytes(&mut cmsg, &mut cpos, b"ApicTimerCalibrated count=");
                cpos += format_u64_dec(initial_count as u64, &mut cmsg[cpos..]);
                emit_info(&cmsg[..cpos]);

                // Verify 3 monotonic APIC timer ticks before disabling IF for WP-11 / WP-14.
                let mut prev_ns = MONOTONIC_CLOCK.now();
                // SAFETY: `ActiveIrqController::Apic` active, PIC masked, LAPIC timer armed.
                unsafe {
                    core::arch::asm!("sti", options(nomem, nostack));
                }
                for _ in 0..2_000_000 {
                    while let Some(item) = DEFERRED_QUEUE.drain_one() {
                        if item.kind == DeferredKind::TimerTick {
                            STORM_DETECTOR.record_drain_progress(0);
                            let cur = MONOTONIC_CLOCK.now();
                            if cur <= prev_ns {
                                emit_fatal_and_halt(EVENT_STAGE, b"apic clock regressed");
                            }
                            prev_ns = cur;
                            wp14_ticks += 1;
                        }
                    }
                    if wp14_ticks >= 3 {
                        break;
                    }
                    // SAFETY: IF=1; halt until next APIC timer tick wakes CPU.
                    unsafe {
                        core::arch::asm!("hlt", options(nomem, nostack));
                    }
                }
                // SAFETY: Return to IF=0 before continuing into service startup or terminal halt.
                unsafe {
                    core::arch::asm!("cli", options(nomem, nostack));
                }
                if wp14_ticks >= 3 {
                    emit_info(b"ApicTimerProgressVerified");
                } else {
                    lapic.stop_timer();
                    set_active_irq_controller(ActiveIrqController::Pic);
                    // SAFETY: Restore PIC cascade IRQ2 + timer IRQ0 fallback cleanly if APIC timer did not fire.
                    unsafe {
                        let pic = &mut *core::ptr::addr_of_mut!(EARLY_PIC);
                        let _ = pic.unmask_irq(2);
                        let _ = pic.unmask_irq(0);
                    }
                    emit_info(b"ApicFallbackPicPit");
                }
            } else {
                lapic.stop_timer();
                set_active_irq_controller(ActiveIrqController::Pic);
                // SAFETY: Restore PIC cascade IRQ2 + timer IRQ0 fallback if APIC/IOAPIC/calibration failed.
                unsafe {
                    let pic = &mut *core::ptr::addr_of_mut!(EARLY_PIC);
                    let _ = pic.unmask_irq(2);
                    let _ = pic.unmask_irq(0);
                }
                emit_info(b"ApicFallbackPicPit");
            }
        } else {
            emit_info(b"ApicFallbackPicPit");
        }
    }

    // Stage 6b (WP-15): Initialize backend-independent Console Core (Serial TX/RX + optional GOP).
    // Emergency panic/NMI paths remain completely independent of `CONSOLE_CORE`.
    #[cfg(feature = "test-wp15-console")]
    let allow_rx_probe = !runtime::cmdline_contains(contract, b"ferrum.rx=off");
    #[cfg(not(feature = "test-wp15-console"))]
    let allow_rx_probe = true;
    let (console_serial_tx, console_serial_rx) = runtime::CONSOLE_CORE.init_serial(allow_rx_probe);
    let console_gop_ok = if let Some(fb) = mapped_fb {
        runtime::FB_VALIDATED.store(true, Ordering::Release);
        runtime::FB_BYTES.store(fb.total_bytes, Ordering::Release);
        runtime::FB_MAPPED_START.store(fb.mapped_phys_start, Ordering::Release);
        runtime::FB_MAPPED_END.store(fb.mapped_phys_end, Ordering::Release);
        let mut surface = ferrum_kernel::console::VolatileMmioSurface::empty();
        // SAFETY: `KERNEL_MMIO_FB_VA` was mapped RW+NX, supervisor-only, Strong Uncacheable
        // (`UC`) over `[fb.mapped_phys_start, fb.mapped_phys_end)` before `VmmReady`, and stays
        // mapped for the Kernel's lifetime with no incompatible WB alias.
        let attach_ok = unsafe {
            surface.attach_mapped(
                ferrum_kernel::vmm::KERNEL_MMIO_FB_VA as usize,
                (fb.mapped_page_count * PAGE_SIZE) as usize,
            )
        }
        .is_ok();
        if attach_ok && runtime::CONSOLE_CORE.init_gop(fb, surface).is_ok() {
            let _ = runtime::CONSOLE_CORE.write_fanout(
                ferrum_abi::console::TARGET_GOP,
                b"Ferrum Native Console (FNC) WP-15 GOP Ready\n",
                ferrum_kernel::console::TextColor::Info,
            );
            runtime::CONSOLE_CORE.step_all_bounded();
            true
        } else {
            false
        }
    } else {
        false
    };
    {
        let mut cmsg = [0u8; 72];
        let mut cpos = 0usize;
        push_bytes(&mut cmsg, &mut cpos, b"ConsoleCoreReady serial_tx=");
        push_bytes(
            &mut cmsg,
            &mut cpos,
            if console_serial_tx { b"1" } else { b"0" },
        );
        push_bytes(&mut cmsg, &mut cpos, b" serial_rx=");
        push_bytes(
            &mut cmsg,
            &mut cpos,
            if console_serial_rx { b"1" } else { b"0" },
        );
        push_bytes(&mut cmsg, &mut cpos, b" gop=");
        push_bytes(
            &mut cmsg,
            &mut cpos,
            if console_gop_ok { b"1" } else { b"0" },
        );
        emit_info(&cmsg[..cpos]);
    }

    // Stage 7: Isolated QEMU test harnesses OR production WP-11 diagnostic Userspace service.
    #[cfg(any(
        feature = "test-wp04-pmm",
        feature = "test-wp05-vmm",
        feature = "test-wp05-pf",
        feature = "test-wp05-nx",
        feature = "test-wp05-ro-write",
    ))]
    kernel_tests::wp04_05::run(contract, hhdm_offset);

    #[cfg(any(feature = "test-wp06-sync", feature = "test-wp07-cap"))]
    kernel_tests::wp06_07::run();

    #[cfg(any(feature = "test-wp08-sched", feature = "test-wp09-ipc"))]
    kernel_tests::wp08_09::run();

    #[cfg(any(feature = "test-wp10-user", feature = "test-wp13-fpu"))]
    kernel_tests::wp10_13::run(
        wp10_staged_elf,
        _syscall_entry,
        _user_thread_enter,
        emit_fpu_status,
    );

    #[cfg(feature = "test-wp14-platform")]
    kernel_tests::wp14::run(
        wp14_ioapic_entries,
        wp14_ioapic_gsi_bases,
        wp14_ioapic_count,
        wp14_tsc,
        wp14_ticks,
    );

    #[cfg(feature = "test-wp15-console")]
    kernel_shell::run_ferrum_shell_session(
        wp15_test_shell_elf,
        true,
        true,
        allow_rx_probe,
        _syscall_entry,
        _user_thread_enter,
        emit_fpu_status,
    );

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
        feature = "test-wp14-platform",
        feature = "test-wp15-console",
    )))]
    {
        run_wp11_diag_service(wp11_staged_elf);
        if let Some(shell_elf) = wp15_prod_shell_elf {
            kernel_shell::run_ferrum_shell_session(
                shell_elf,
                false,
                false,
                allow_rx_probe,
                _syscall_entry,
                _user_thread_enter,
                emit_fpu_status,
            );
        }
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
