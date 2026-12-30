// SPDX-License-Identifier: GPL-2.0-or-later

//! WP-10 Ring 3 / syscall and WP-13 FP/SIMD/KernelFpuGuard QEMU integration harnesses.

use core::sync::atomic::Ordering;
use ferrum_kernel::diag::buffer::EVENT_STAGE;
use ferrum_kernel::pmm::KERNEL_PMM;
use ferrum_kernel::runtime::{
    allocate_user_fpu_state, emit_fatal_and_halt, emit_info, format_u64_dec, terminal_halt,
};
use ferrum_kernel::vmm::paging::X86Tlb;
use ferrum_kernel::vmm::{HhdmPageAccessor, KERNEL_VMM};

#[allow(unused_variables)]
pub fn run(
    wp10_staged_elf: Option<(u64, usize)>,
    _syscall_entry: unsafe extern "C" fn(),
    _user_thread_enter: unsafe extern "C" fn(*const ferrum_kernel::syscall::SyscallFrame) -> !,
    emit_fpu_status: fn(&ferrum_kernel::arch::x86_64::fpu::FpuReadySnapshot),
) {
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
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
        if ferrum_kernel::runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 ipc init failed");
        }
        if ferrum_kernel::runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp10 sched init failed");
        }
        let peer_dom = ferrum_kernel::runtime::DOMAINS
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer domain failed"));
        ferrum_kernel::runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
        ferrum_kernel::runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

        let (staged_phys, staged_len) = wp10_staged_elf
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 module not staged"));
        let contract = published_contract()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 no boot contract"));
        let hhdm = contract
            .hhdm_offset
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 no hhdm"));
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
                // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
                            &ferrum_kernel::runtime::DOMAINS,
                            &ferrum_kernel::runtime::REVOCATION,
                            &ferrum_kernel::runtime::PROCS,
                            &ferrum_kernel::runtime::THREADS,
                            &ferrum_kernel::runtime::SCHED,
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
                let (diag_h, diag_c) = ferrum_kernel::runtime::DOMAINS
                    .grant_root(
                        &ferrum_kernel::runtime::REVOCATION,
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

                let pair = ferrum_kernel::runtime::IPC
                    .create_channel_pair(
                        &ferrum_kernel::runtime::DOMAINS,
                        &ferrum_kernel::runtime::REVOCATION,
                        loaded.domain,
                        peer_dom,
                    )
                    .unwrap_or_else(|_| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 channel pair failed")
                    });
                ep_h_raw = pack_handle_token(pair.handle_a);
                ep_c_raw = pack_cap_token(pair.cap_a);

                let peer_thread = ferrum_kernel::runtime::THREADS
                    .allocate_thread(
                        &ferrum_kernel::runtime::DOMAINS,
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
            ferrum_kernel::runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
            ferrum_kernel::runtime::PROC_SLOT
                .store(loaded.process.slot_idx() as u64, Ordering::Release);
            ferrum_kernel::runtime::PROC_GEN
                .store(loaded.process.generation() as u64, Ordering::Release);
            ferrum_kernel::runtime::ACTIVE.store(true, Ordering::Release);
            // Release the local diagnostic pin copy now that `loaded.thread` owns its own pin.
            let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));

            let plan = ferrum_kernel::runtime::SCHED
                .prepare_switch_plan(&ferrum_kernel::runtime::THREADS, false, ThreadState::Ready)
                .ok()
                .flatten()
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp10 switch plan failed"));
            // SAFETY: Single-core switch through the unified Scheduler handoff path.
            unsafe {
                ferrum_kernel::runtime::apply_switch_plan_and_switch(plan);
            }

            // For phase 0, the first return to `kernel_main` occurs when Ring 3 blocks inside
            // `SYS_IPC_WAIT` on the empty channel. Verify `Blocked`, wake via `send_async_waking`,
            // verify `Ready`, and resume the Thread through the same unified handoff path.
            if let Some((ep_b, h_b, c_b, peer_thread)) = phase0_peer {
                if ferrum_kernel::runtime::THREADS.thread_state(loaded.thread)
                    != Ok(ThreadState::Blocked)
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 waiter not blocked");
                }
                emit_info(b"Wp10WaitBlocked");

                let peer_lease = ferrum_kernel::runtime::DOMAINS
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
                if ferrum_kernel::runtime::IPC
                    .send_async_waking(
                        &ferrum_kernel::runtime::DOMAINS,
                        &ferrum_kernel::runtime::REVOCATION,
                        &peer_auth,
                        peer_thread,
                        seed_msg,
                        None,
                        &ferrum_kernel::runtime::THREADS,
                        &ferrum_kernel::runtime::SCHED,
                    )
                    .is_err()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer send_waking failed");
                }
                let _ = ferrum_kernel::runtime::DOMAINS.release_lease(
                    &ferrum_kernel::runtime::REVOCATION,
                    peer_dom,
                    peer_lease,
                );
                if ferrum_kernel::runtime::THREADS.thread_state(loaded.thread)
                    != Ok(ThreadState::Ready)
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 waiter not woken to ready");
                }
                emit_info(b"Wp10WaitWoken");

                let resume_plan = ferrum_kernel::runtime::SCHED
                    .prepare_switch_plan(
                        &ferrum_kernel::runtime::THREADS,
                        false,
                        ThreadState::Ready,
                    )
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 resume plan failed")
                    });
                // SAFETY: Resumes the woken User Thread through the unified handoff path.
                unsafe {
                    ferrum_kernel::runtime::apply_switch_plan_and_switch(resume_plan);
                }

                // Second return to `kernel_main` in phase 0 occurs when Ring 3 blocks inside
                // `SYS_IPC_WAIT(cond=2, Completion)` on its pending `SYS_IPC_SEND`.
                // Receive the message from `peer_dom` AND wake the Completion waiter via the
                // production `wake_recv_completion_waiters` path!
                if ferrum_kernel::runtime::THREADS.thread_state(loaded.thread)
                    != Ok(ThreadState::Blocked)
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp waiter not blocked");
                }
                emit_info(b"Wp10CompWaitBlocked");

                let peer_lease2 = ferrum_kernel::runtime::DOMAINS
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
                match ferrum_kernel::runtime::IPC.receive(
                    &ferrum_kernel::runtime::DOMAINS,
                    &ferrum_kernel::runtime::REVOCATION,
                    &ferrum_kernel::runtime::COORD,
                    &peer_auth2,
                ) {
                    Ok(Some(msg)) if msg.payload_bytes() == b"from-ring3" => {}
                    _ => emit_fatal_and_halt(EVENT_STAGE, b"wp10 peer recv failed"),
                }
                if ferrum_kernel::runtime::IPC
                    .wake_recv_completion_waiters(
                        ep_b,
                        &ferrum_kernel::runtime::THREADS,
                        &ferrum_kernel::runtime::SCHED,
                    )
                    .is_err()
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp wake failed");
                }
                let _ = ferrum_kernel::runtime::DOMAINS.release_lease(
                    &ferrum_kernel::runtime::REVOCATION,
                    peer_dom,
                    peer_lease2,
                );
                if ferrum_kernel::runtime::THREADS.thread_state(loaded.thread)
                    != Ok(ThreadState::Ready)
                {
                    emit_fatal_and_halt(EVENT_STAGE, b"wp10 comp waiter not woken to ready");
                }
                emit_info(b"Wp10CompWaitWoken");

                let resume_plan2 = ferrum_kernel::runtime::SCHED
                    .prepare_switch_plan(
                        &ferrum_kernel::runtime::THREADS,
                        false,
                        ThreadState::Ready,
                    )
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| {
                        emit_fatal_and_halt(EVENT_STAGE, b"wp10 resume plan2 failed")
                    });
                // SAFETY: Resumes the woken User Thread to observe Completed outcome and finish.
                unsafe {
                    ferrum_kernel::runtime::apply_switch_plan_and_switch(resume_plan2);
                }
            }

            // Kernel execution CONTINUES right here after every User Thread exits or faults!
            let state = ferrum_kernel::runtime::THREADS.thread_state(loaded.thread);
            let exit_code = ferrum_kernel::runtime::USER_EXIT_CODE.load(Ordering::Acquire);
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
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
        if ferrum_kernel::runtime::IPC.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 ipc init failed");
        }
        if ferrum_kernel::runtime::SCHED.init().is_err() {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 sched init failed");
        }
        let peer_dom = ferrum_kernel::runtime::DOMAINS
            .create_domain(DomainKind::KernelWorker, None)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 peer domain failed"));
        ferrum_kernel::runtime::PEER_DOM_SLOT.store(peer_dom.slot_idx() as u64, Ordering::Release);
        ferrum_kernel::runtime::PEER_DOM_GEN.store(peer_dom.generation() as u64, Ordering::Release);

        let (staged_phys, staged_len) = wp10_staged_elf
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 module not staged"));
        let contract = published_contract()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 no boot contract"));
        let hhdm = contract
            .hhdm_offset
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 no hhdm"));
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        let elf_bytes = unsafe {
            core::slice::from_raw_parts((hhdm.saturating_add(staged_phys)) as *const u8, staged_len)
        };
        let mut accessor = HhdmPageAccessor {
            hhdm_offset: hhdm,
            phys_limit: contract.phys_addr_width.exclusive_limit(),
        };

        let spawn_mode = |idx: usize, flags: u32, tag: u64, accessor: &mut HhdmPageAccessor| {
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
                            &ferrum_kernel::runtime::DOMAINS,
                            &ferrum_kernel::runtime::REVOCATION,
                            &ferrum_kernel::runtime::PROCS,
                            &ferrum_kernel::runtime::THREADS,
                            &ferrum_kernel::runtime::SCHED,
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
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
            unsafe {
                core::ptr::write((hhdm.saturating_add(phys)) as *mut UserBootInfo, binfo);
            }
            let _ = KERNEL_VMM.with_vmm(|vmm| vmm.unpin_for_thread(as_pin));
        };

        let loaded_a = spawn_mode(0, 3, 0x1301, &mut accessor);
        let pair_a = ferrum_kernel::runtime::IPC
            .create_channel_pair(
                &ferrum_kernel::runtime::DOMAINS,
                &ferrum_kernel::runtime::REVOCATION,
                loaded_a.domain,
                peer_dom,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 ch A failed"));
        let peer_ta = ferrum_kernel::runtime::THREADS
            .allocate_thread(
                &ferrum_kernel::runtime::DOMAINS,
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
        let pair_b = ferrum_kernel::runtime::IPC
            .create_channel_pair(
                &ferrum_kernel::runtime::DOMAINS,
                &ferrum_kernel::runtime::REVOCATION,
                loaded_b.domain,
                peer_dom,
            )
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 ch B failed"));
        let peer_tb = ferrum_kernel::runtime::THREADS
            .allocate_thread(
                &ferrum_kernel::runtime::DOMAINS,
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
        ferrum_kernel::runtime::ACTIVE.store(true, Ordering::Release);
        let plan1 = ferrum_kernel::runtime::SCHED
            .prepare_switch_plan(&ferrum_kernel::runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan1 failed"));
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        unsafe {
            ferrum_kernel::runtime::apply_switch_plan_and_switch(plan1);
        }
        if ferrum_kernel::runtime::THREADS.thread_state(loaded_a.thread) != Ok(ThreadState::Blocked)
            || ferrum_kernel::runtime::THREADS.thread_state(loaded_b.thread)
                != Ok(ThreadState::Blocked)
        {
            emit_fatal_and_halt(EVENT_STAGE, b"wp13 threads did not both block");
        }

        // Wake A and B; both resume in turn, verify their XMM/YMM patterns bit-for-bit, and exit 101/102.
        let wake_one = |ep: ferrum_kernel::ipc::EndpointId,
                        hb: ferrum_kernel::cap::HandleToken,
                        cb: ferrum_kernel::cap::CapToken,
                        pt: ferrum_kernel::thread::ThreadId| {
            let lease = ferrum_kernel::runtime::DOMAINS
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
            if ferrum_kernel::runtime::IPC
                .send_async_waking(
                    &ferrum_kernel::runtime::DOMAINS,
                    &ferrum_kernel::runtime::REVOCATION,
                    &auth,
                    pt,
                    msg,
                    None,
                    &ferrum_kernel::runtime::THREADS,
                    &ferrum_kernel::runtime::SCHED,
                )
                .is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 wake send failed");
            }
            let _ = ferrum_kernel::runtime::DOMAINS.release_lease(
                &ferrum_kernel::runtime::REVOCATION,
                peer_dom,
                lease,
            );
        };
        wake_one(pair_a.ep_b, pair_a.handle_b, pair_a.cap_b, peer_ta);
        wake_one(pair_b.ep_b, pair_b.handle_b, pair_b.cap_b, peer_tb);
        let plan2 = ferrum_kernel::runtime::SCHED
            .prepare_switch_plan(&ferrum_kernel::runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan2 failed"));
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        unsafe {
            ferrum_kernel::runtime::apply_switch_plan_and_switch(plan2);
        }
        if ferrum_kernel::runtime::THREADS.thread_state(loaded_a.thread) != Ok(ThreadState::Exited)
            || ferrum_kernel::runtime::THREADS.thread_state(loaded_b.thread)
                != Ok(ThreadState::Exited)
            || ferrum_kernel::runtime::THREADS.join(loaded_a.thread) != Ok(101)
            || ferrum_kernel::runtime::THREADS.join(loaded_b.thread) != Ok(102)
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
                let _ = ferrum_kernel::runtime::THREADS.request_exit(tid, arg as i32);
                let _ = ferrum_kernel::runtime::THREADS.finish_exit(tid);
                ferrum_kernel::runtime::handoff_to_scheduler(ThreadState::Exited);
            }
            fn wp13_kthread_unused(_arg: usize) -> i32 {
                77
            }

            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
            let kt_bot = unsafe { core::ptr::addr_of!(WP13_KTHR_STACK.0) as usize };
            let kt_top = kt_bot + KTHR_STACK_SIZE;
            let ktid = ferrum_kernel::runtime::THREADS
                .allocate_thread(
                    &ferrum_kernel::runtime::DOMAINS,
                    peer_dom,
                    None,
                    ThreadPriority::Normal,
                )
                .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread alloc failed"));
            ferrum_kernel::runtime::THREADS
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
            if ferrum_kernel::runtime::THREADS.mark_ready(ktid).is_err()
                || ferrum_kernel::runtime::SCHED
                    .enqueue_ready(&ferrum_kernel::runtime::THREADS, ktid)
                    .is_err()
            {
                emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread enqueue failed");
            }
            let kplan = ferrum_kernel::runtime::SCHED
                .prepare_switch_plan(&ferrum_kernel::runtime::THREADS, false, ThreadState::Ready)
                .ok()
                .flatten()
                .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 kthread plan failed"));
            // SAFETY: IF=0, no locks held; exercises KernelOnly clean-init restore path.
            unsafe {
                ferrum_kernel::runtime::apply_switch_plan_and_switch(kplan);
            }
            if ferrum_kernel::runtime::THREADS.thread_state(ktid) != Ok(ThreadState::Exited)
                || ferrum_kernel::runtime::THREADS.join(ktid) != Ok(77)
                || ferrum_kernel::runtime::THREADS
                    .reclaim_exited(ktid)
                    .is_err()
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
        ferrum_kernel::runtime::USER_EXIT_CODE.store(u64::MAX, Ordering::Release);
        ferrum_kernel::runtime::PROC_SLOT
            .store(loaded_c.process.slot_idx() as u64, Ordering::Release);
        ferrum_kernel::runtime::PROC_GEN
            .store(loaded_c.process.generation() as u64, Ordering::Release);
        ferrum_kernel::runtime::ACTIVE.store(true, Ordering::Release);
        let plan3 = ferrum_kernel::runtime::SCHED
            .prepare_switch_plan(&ferrum_kernel::runtime::THREADS, false, ThreadState::Ready)
            .ok()
            .flatten()
            .unwrap_or_else(|| emit_fatal_and_halt(EVENT_STAGE, b"wp13 plan3 failed"));
        // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
        unsafe {
            ferrum_kernel::runtime::apply_switch_plan_and_switch(plan3);
        }
        let pstatus = ferrum_kernel::runtime::PROCS
            .exit_status(loaded_c.process)
            .unwrap_or_else(|_| emit_fatal_and_halt(EVENT_STAGE, b"wp13 proc status failed"));
        let ts_c = ferrum_kernel::runtime::THREADS.thread_state(loaded_c.thread);
        let ec_c = ferrum_kernel::runtime::USER_EXIT_CODE.load(Ordering::Acquire);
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
            let rec = ferrum_kernel::runtime::THREADS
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
            // SAFETY: Single-core QEMU test harness executing with validated Kernel invariants.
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
}
